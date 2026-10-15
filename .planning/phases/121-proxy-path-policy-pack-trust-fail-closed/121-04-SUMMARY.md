---
phase: 121-proxy-path-policy-pack-trust-fail-closed
plan: 04
subsystem: nono-proxy reverse.rs
tags: [fail-closed, proxy, spiffe, redaction, UPSEC-02]
requires: ["121-03"]
provides: ["per-site SPIFFE forward-path gate helpers", "shared SPIFFE audit-path helper", "no-leak tests for header/basic_auth/require_auth failures"]
key-files:
  modified: [crates/nono-proxy/src/reverse.rs]
metrics:
  tasks: 3
  files: 1
completed: 2026-10-15
---

# Phase 121 Plan 04: SPIFFE forward-path gate seam and WR-D Summary

Single production file `crates/nono-proxy/src/reverse.rs`; commit a7185a71 (tasks 1 and 2 share one commit because they interleave in one file).

## What changed
- D-21: extracted `spiffe_route_forward_gate` (site 2) and `spiffe_assertion_forward_gate` (site 3), two distinct private async helpers. Each builds the upstream URL, calls `resolve_upstream_target`, and on mismatch calls `deny_forward_path_mismatch` (403 + EndpointPolicy audit) and returns `Ok(None)`. Handlers await them at the same position as before: after the session-token auth step, before `check_host` and the credential mint. No new bypass; helpers are private.
- D-15: shared `spiffe_audit_path(upstream_path, session_token)` replaces the two inline `RedactedTarget` constructions in the SPIFFE success audit paths.
- Test driver: `wr02_tests::drive` now delegates to `drive_with_header(Option<InjectMode>, path, require_auth, rules, header)`; existing callers use `DEFAULT_HEADER` (unchanged meaning). `None` = no-credential route.
- `wr01_structural_all_upstream_parses_are_gated` updated: helper-held call sites exempt from the "check_host follows" rule, plus a check that each helper body holds both `resolve_upstream_target(` and `deny_forward_path_mismatch(`.

## New tests (9; suite 406 -> 415)
- `spiffe_gate_tests`: `spiffe_route_forward_gate_denies_diverging_wire_path`, `spiffe_assertion_forward_gate_denies_diverging_wire_path` (4 diverging paths each, incl. one carrying the session token; asserts None, 403, EndpointPolicy reason `endpoint_policy.forward_path_mismatch`, no token in audit/response/tracing, non-empty capture), `..._passes_matching_path` x2, `spiffe_handlers_call_their_gate_before_check_host_and_mint` (source-order pin auth < gate < check_host < mint per handler).
- `wr02_tests`: `wr02_spiffe_audit_path_masks_secrets`, `wr02_header_mode_auth_failure_leaks_nothing`, `wr02_basic_auth_mode_auth_failure_leaks_nothing`, `wr02_require_auth_failure_leaks_nothing` (each: wrong and missing credential, asserts 401/401/407, AuthenticationFailed audit with a reason, upstream not contacted, `assert_run_clean` on audit/response/error/tracing).

## Perturbation evidence (temporary, reverted via git checkout, never committed; run after commit)
| Perturbation | Tests that went red |
|---|---|
| Route helper bypasses gate (parse only) | `spiffe_route_forward_gate_denies_diverging_wire_path`, `wr01_structural_all_upstream_parses_are_gated` |
| Assertion helper bypasses gate | `spiffe_assertion_forward_gate_denies_diverging_wire_path`, `wr01_structural_...` |
| Self-canonical rule in `forward_path_matches_policy` (wire vs wire) | 9: both SPIFFE denies tests, `gate_rows_match_literal_verdicts`, 3 `config::tests::wr01_gate_*`, `wr01_differential_hard_coded_exploits_rejected`, `wr01_resolve_upstream_target_behavior_literal_rows`, `wr01_e2e_gate_alone_blocks_on_unconstrained_route` |
| `spiffe_audit_path` returns unredacted path | `wr02_spiffe_audit_path_masks_secrets` |
| header/basic_auth failure warn! logs the token | `wr02_header_mode_...`, `wr02_basic_auth_mode_...` |
| require_auth Bearer-failure warn! logs the token | `wr02_require_auth_failure_leaks_nothing` |
| Route handler stops calling its helper (inline parse) | `spiffe_handlers_call_their_gate_before_check_host_and_mint`, `wr01_structural_...` (structural only) |

## Gates actually run
- `cargo test -p nono-sandbox-proxy --lib`: exit 0, 415 passed, 0 failed (baseline 406). `reverse::` filter: 114 tests.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: exit 0 (run before commit; tree unchanged after). `cargo fmt --all -- --check`: exit 0. Windows host only; reverse.rs has no cfg(target_os) code, cross gate left to plan 10.
- `git status --porcelain crates/` empty after perturbation reverts.

## Deviations / residual gaps
- **Handler-level tests NOT delivered (documented infeasibility, per plan).** `handle_spiffe_route` and `handle_spiffe_assertion_credential` cannot be driven: `ManagedUpstreamAuth::SpiffeJwt` and `SpiffeAssertionTokenCache` hold a concrete `SpiffeJwtSource` wrapping a live `spiffe_workload::JwtSource` (needs a SPIRE agent; no test constructor). A recording stub needs a production type change (trait or enum seam), an architectural decision. Consequences: the four named handler tests (`handle_spiffe_route_denies_diverging_forward_path`, assertion counterpart, and the two `..._refuses_plain_http_non_loopback_before_mint`) do not exist. Deleting a helper CALL from a handler is caught only by the structural order test, not a behavior test. `http_scheme_gate` removal at the two SPIFFE sites has no behavior test (only the helper-level `s2p_*` tests on the function itself), so perturbation row 17 cannot go red at behavior level. Plan 09 should record this as a residual gap for operator acceptance, or the operator may approve a `SpiffeJwtSource` test seam.
- Tasks 1 and 2 landed as one commit (one file, interleaved edits).
- `wr02_audit_reason_lacks_phantom` (known flaky) passed in all runs here; not touched.
- Baseline captured as 406 (full lib suite) rather than `--list` output.

## Self-Check
Commit a7185a71 exists; file exists. Self-check is not security evidence; see perturbation table for what was actually exercised.
