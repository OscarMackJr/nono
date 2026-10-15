---
phase: 121-proxy-path-policy-pack-trust-fail-closed
plan: 05
subsystem: nono-proxy
tags: [oauth2, spiffe, no-secret, tests]
requires: []
provides:
  - exchange_assertion_for_token (post-fetch seam in crates/nono-proxy/src/oauth2.rs)
affects: [crates/nono-proxy/src/oauth2.rs]
key-files:
  modified: [crates/nono-proxy/src/oauth2.rs]
requirements: [UPSEC-02]
metrics:
  completed: 2026-10-15
---

# Phase 121 Plan 05: jwt-bearer exchange no-secret seam Summary

Split `exchange_jwt_assertion` into the SVID fetch plus a separately callable
`exchange_assertion_for_token` (pure extraction, same ordering, assertion stays
`Zeroizing`), and added loopback-driven sentinel tests for each error site.

## Commits
- a8a225eb: test(121-05): split jwt-bearer exchange and add no-secret tests per error site

## Tests
- `wr02_jwt_assertion_invalid_token_url_lacks_secret` (non-loopback http, unparsable URL)
- `wr02_jwt_assertion_error_status_body_not_echoed` (401 body echoes assertion and token; asserts "401" reported)
- `wr02_jwt_assertion_malformed_json_not_echoed` (200 with malformed JSON containing both sentinels)
- Each asserts the error text and captured tracing events exclude `ASSERTION-SENTINEL-VALUE` / `TOKEN-SENTINEL-VALUE`.
- `cargo test -p nono-sandbox-proxy --lib -- oauth2::tests`: exit 0, 20 passed (17 existing + 3 new).
- Perturbation proof: temporarily appending the response body to the status error made the 401 test FAIL; reverted (not committed). The other two sites were not perturbed.

## Deviations
- [Rule 1 - test design] `assert_clean` rejects an empty capture as vacuous, and the extracted function itself emits no logs (the warn! lives in the SpiffeTokenCache caller). Tests therefore call a small `log_like_refresh` helper that emits the same `warn!` the cache refresh path emits with the error text, so the capture sink is exercised by the actual error string. The production warn! path in `get_or_refresh` itself is not driven by these tests (needs a live SPIRE source).

## Gates
- `cargo fmt --all -- --check`: exit 0
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: exit 0 (Windows host)
- `grep -c "cfg(target_os" oauth2.rs` = 0, so no cross-target clippy needed.
- Self-check is not security evidence; no code-review gate was run.

## Known Stubs
None.

## Self-Check: PASSED
Commit a8a225eb present; oauth2.rs modified as described.
