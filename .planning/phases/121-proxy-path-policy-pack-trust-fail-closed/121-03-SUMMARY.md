---
phase: 121-proxy-path-policy-pack-trust-fail-closed
plan: 03
subsystem: nono-proxy reverse.rs tests
tags: [tests, fail-closed, proxy, UPSEC-02]
requires: ["121-02"]
provides: ["timing-free negative evidence in reverse.rs tests", "literal rows for forward gate and loopback classifier"]
key-files:
  modified: [crates/nono-proxy/src/reverse.rs]
metrics:
  tasks: 3
  files: 1
completed: 2026-10-15
---

# Phase 121 Plan 03: reverse.rs test hardening Summary

Tests-only change to `crates/nono-proxy/src/reverse.rs` (all edits below the first `#[cfg(test)]`; no production code touched). Commit: 97f8694c (tasks 1-3 landed as one commit because all three touch one file's test modules).

## What changed
- D-07: deleted `wr01_segments`, `wr01_wire_segments`, `wr01_corpus`, `wr01_differential_gate_vs_matcher_and_url_crate`. Kept `wr01_differential_hard_coded_exploits_rejected` and the structural tests. Gate coverage now lives in `config::endpoint_regression::gate_rows` (plan 02; `gate_rows_match_literal_verdicts` and `gate_wire_literals_equal_url_crate_output`, confirmed present before deletion).
- D-08: added `wr01_resolve_upstream_target_behavior_literal_rows` (8 rows + returned-tuple check) and `s2p_is_local_only_target_literal_rows` (10 rows incl. empty set => false, v4-mapped => false, mixed => false).
- D-12: `ghsa_8r33_drive` negative cases no longer use a 500 ms window; the listener is kept and polled once with nonblocking `accept()` after the handler returned (WouldBlock = zero accepts). Positive case keeps the acceptor thread + 5 s wait. Removed the three `elapsed < 2s` assertions and the `elapsed` plumbing. Added `s2p_connect_http_mixed_resolution_dials_nothing`.
- D-13: `s2p_e2e_http_ipv6_loopback_route` panics if `[::1]` cannot be bound unless `NONO_TEST_SKIP_IPV6` is set (then loud `SKIPPED` line).
- D-14: `assert_run_clean` adds `pct_all(PHANTOM, true/false)` needles (audit, response, error, tracing) whenever PHANTOM is a needle; new `wr02_encoded_phantom_denial_leaks_nothing` (url_path, encoded phantom, 403 via endpoint rule, `[REAL, PHANTOM]`).
- D-17: new names/comments describe behavior only.

## Verification actually run
- `cargo test -p nono-sandbox-proxy --lib -- reverse::` : 105 tests, ok (exit 0).
- `reverse::s2p_tests reverse::tests::ghsa` : 21 tests, ok, 3 consecutive runs.
- `reverse:: config::endpoint_regression` : 120 tests (>= 40).
- `cargo fmt --all -- --check` ok; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` ok (Windows host only; no cfg-gated Unix code touched, cross gate left to plan 10).
- Perturbation proof (temporary, reverted, not committed): (a) `is_local_only_target` `all` -> `any` made `s2p_connect_http_mixed_resolution_dials_nothing`, `s2p_http_rejects_poisoned_mixed_resolution`, `s2p_is_local_only_target_literal_rows` fail; (b) disabling the mismatch check in `resolve_upstream_target` made `wr01_resolve_upstream_target_behavior_literal_rows` and `wr01_e2e_gate_alone_blocks_on_unconstrained_route` fail. The ghsa Legacy/Policy tests did NOT fail under (b) because the matcher denies those paths before the forward gate; the unconstrained-route test is the one that isolates the gate.
- NOT perturbation-proven: the encoded-phantom needles, the IPv6 panic path (host binds [::1], so panic/SKIPPED branches were not exercised), and the zero-accept check in `ghsa_8r33_drive` negative cases specifically (covered indirectly by (b)).

## Deviations / issues
- Task 3 commit merged with tasks 1-2 (single file).
- Observed flake: `wr02_audit_reason_lacks_phantom` failed twice with "log capture was empty (vacuous)" in ~35 runs of the combined filter right after heavy builds (thread-local tracing recorder; likely tracing callsite-interest race under CPU load). 0 failures in 20 baseline (HEAD) runs and 25 subsequent runs of the new code, so not conclusively attributable. Not fixed (out of scope; touching the capture harness is a separate decision). Recommend a follow-up if it recurs in CI.
- Plan text said "401 rejection path" for the encoded-phantom test; the existing harness yields a 403 endpoint-rule denial, so that is what is asserted.

## Self-Check
Files and commit 97f8694c exist. Self-check is not security evidence; see the verification list for what was actually run.
