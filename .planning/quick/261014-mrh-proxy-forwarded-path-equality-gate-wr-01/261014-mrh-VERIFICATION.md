---
phase: quick-261014-mrh
verified: 2026-10-14
status: passed
score: 7/7 must-haves verified
---

# Verification: forwarded-path equality gate (WR-01) + IN-04

All truths verified independently; tree clean before and after each perturbation.

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | Matcher-referenced equality gate, 403 on mismatch | VERIFIED | `forward_path_matches_policy` (config.rs ~1527) compares `normalize_path(wire minus base)` with `normalize_path(request_path)`. Component-boundary check present. |
| 2 | `//..` bypass blocked e2e | VERIFIED | `wr01_e2e_interior_empty_dotdot_blocked` passes. |
| 3 | Gate alone blocks `#` and `//..` | VERIFIED | Perturbation 1 (both `#` checks and the `//`+`..` rule removed): the `wr01_e2e_fragment_blocked`, `wr01_e2e_interior_empty_dotdot_blocked`, `wr01_e2e_gate_alone_blocks_on_unconstrained_route` and all `ghsa_8r33_` e2e tests still pass. The perturbation applied: `ghsa_8r33_fragment_delimiter_is_ambiguous`, `wr01_ambiguous_interior_empty_with_dotdot` and the differential (a) test failed. |
| 4 | Source rule rejects interior-empty + `..`; `/a//b` and trailing `/` allowed | VERIFIED | Rule in `path_is_ambiguous`; `wr01_ambiguous_*` tests pass. |
| 5 | Legitimate traffic passes | VERIFIED | `wr01_gate_accepts_equivalent_encodings`, `wr01_e2e_benign_encoded_path_and_query_reach_origin`, `wr01_gate_url_path_inject_mode_credentials` and the differential pass. |
| 6 | Every production `parse_upstream_url` is behind one gated wrapper | VERIFIED | My grep: the only non-test caller is `resolve_upstream_target` (reverse.rs:1382). The three call sites (356, 643, 970) each have an else-branch that calls `deny_forward_path_mismatch` and returns, and each runs before `check_host` (363, 668, 986). The structural tests pass. |
| 7 | IN-04 flake fixed | VERIFIED | No `from_millis(150)` remains; the harness uses `std::sync::mpsc` (reverse.rs:4450). |

## Perturbation 2
`forward_path_matches_policy` forced to return `true`: 5 `wr01_` tests failed, including the e2e `wr01_e2e_gate_alone_blocks_on_unconstrained_route`, the differential tests and the gate unit tests. After restore, the tree is clean.

The other e2e exploit tests still pass under this perturbation because the ambiguity rule blocks them first. That is the intended layering, and each layer is proven independently by perturbation 1.

## Test runs (own runs, cargo exit 0, tests ran)
- `cargo test -p nono-sandbox-proxy wr01_`: 14 passed, 0 failed.
- `cargo test -p nono-sandbox-proxy ghsa_8r33_`: 16 passed, 0 failed.

## Site enumeration (own grep of crates/)
- reverse.rs: `Url::parse` is only inside `parse_upstream_url`, which is called only by `resolve_upstream_target`. Gated.
- server.rs:834, 910: plain forward proxy and CONNECT, no endpoint policy. N/A.
- oauth2.rs:219, 631 and route.rs:419: operator-config URLs. N/A.
- `trim_end_matches('/')` in reverse.rs (348, 635, 959) only builds the URL that then goes through the gate. Other crates are unrelated.
- config.rs:1532 parses `route_upstream`, which is operator config.

## Anti-patterns
None blocking.

## Human verification
None required.
