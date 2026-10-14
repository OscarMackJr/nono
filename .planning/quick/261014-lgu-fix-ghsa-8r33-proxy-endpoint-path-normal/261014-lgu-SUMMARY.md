---
phase: quick-261014-lgu
plan: 01
status: complete
requirements: [GHSA-8r33-hr9m-69wh, UPST-1828]
commits: [091c2652, e62eaecd, f38bbb81]
files_modified:
  - crates/nono-proxy/src/config.rs
  - crates/nono-proxy/src/reverse.rs
  - crates/nono-cli/src/query_ext.rs
---

# Quick 261014-lgu: GHSA-8r33 proxy endpoint path normalization + #1828 Summary

Hand-ported upstream GHSA-8r33-hr9m-69wh (stage 1 dot-segment collapse, stage 2 ambiguity rejection) plus above-root `..` denial (deliberate divergence) and #1828 (`*` no longer crosses `/`) into nono-proxy, with display-matcher parity in nono-cli.

## Commits
- 091c2652 test(proxy): add failing regressions (tests-only, plus Debug derive on EndpointPolicyOutcome and a temporary stub)
- e62eaecd fix(proxy): reject ambiguous endpoint paths and collapse dot-segments before matching
- f38bbb81 fix(proxy): make * stop at / in endpoint path patterns

## Red evidence (Task 1, unfixed matchers)
`cargo test -p nono-sandbox-proxy ghsa_8r33_`: `test result: FAILED. 4 passed; 11 failed` (assertion failures on vulnerable behavior, e.g. `!rules.is_allowed("GET","/v1/public/../secrets")`, "/x/../../v1/y must be ambiguous", reverse gate got 502 i.e. forwarded instead of 403). The 4 that passed pre-fix were benign-path/control tests and the above-root reverse-gate test (the unnormalized raw path already fails to match `/v1/**`; its red coverage is at config level). 
`cargo test -p nono-sandbox-cli ghsa_8r33_` (list proved 1 selected): `FAILED. 0 passed; 1 failed` (`!path_matches_endpoint_rules("/repos/one/two")`).

## Green / gates
- `cargo test -p nono-sandbox-proxy`: lib `322 passed; 0 failed` (other proxy test binaries 4 and 6 passed, no failures)
- `cargo test -p nono-sandbox-cli ghsa_8r33_`: `1 passed; 0 failed`; `cargo test -p nono-sandbox-cli query_ext`: `23 passed; 0 failed`
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: exit 0
- `cargo fmt --all -- --check`: exit 0
- Cross-target clippy: not triggered. Edits are not inside any cfg-gated region (config.rs, reverse.rs tests, query_ext.rs `path_matches_endpoint_rules`, none cfg-gated).

## Perturbation proof (after Task 2, check disabled with `if false &&`, then restored)
- is_allowed site only: 3 failed (`endpoint_rules_reject_ambiguous_paths`, `above_root_escape_denied_at_both_sites`, plus the not-yet-fixed wildcard test). Reverse gate tests still pass because the evaluate gate backs it up (defense in depth), so the is_allowed site is covered by config-level tests.
- evaluate site only: 5 failed (`endpoint_policy_denies_path_parameter_traversal`, `above_root_escape_denied_at_both_sites`, both reverse-gate exploit tests, plus the wildcard test).
- Both restored; verified by diff and green rerun.

## Design decisions (accurate statements)
1. Forwarded path: the plan said "raw path forwarded". Confirmed only partly accurate. reverse.rs builds `upstream_url = route.upstream.trim_end_matches('/') + transformed_path` (~l.346) and runs it through `parse_upstream_url` (~l.1351), which uses `url::Url::parse(..).path()`. That WHATWG-normalizes dot-segments (including `%2e` forms) and `\` for http/https; the normalized `upstream_path_full` is what the request line uses. The matcher-vs-origin disagreement therefore remains for `;`-style path params, double-encoding, encoded separators (url crate leaves those), so rejection of ambiguous paths (not normalize-and-allow) is still the control.
2. Ambiguity checked in is_allowed when rules non-empty, and in evaluate only when `!allows_all_without_l7()`; deny label `endpoint_policy.ambiguous_path`. Query string exempt.
3. Above-root `..` is DENIED (operator decision, stricter than upstream clamping). Two reasons: (a) base-path upstreams: origin resolves `https://h/api/x/../../v1/y` to `/v1/y` outside the route base with the credential injected; (b) SECOND reason from the plan checker: the url crate itself collapses `/api/x/../../v1/y` to `/v1/y` before the request line is built, so the forwarded path would differ from what the matcher judged. Single source of truth: `resolve_dot_segments` returns segments plus an `escaped_root` flag; `normalize_path` clamps (doc says not safe on unvetted paths), `path_is_ambiguous` uses the flag.

## Caller-class enumeration
Re-ran grep for `normalize_path|Glob::new|is_allowed(|.evaluate(`. Endpoint-rule consumers in nono-proxy: only reverse.rs gate (is_allowed ~119, evaluate ~155), both before SPIFFE/credential dispatch. route.rs hits are tests; connect.rs, external.rs, filter.rs, server.rs, nono-cli proxy_runtime.rs do not match endpoint rules (host-level only): N/A. No tls_intercept dir in fork. query_ext.rs has its own display `normalize_path`: only literal_separator applied (diagnostic, not access control; ambiguity/dot-segments intentionally not ported). Glob compile sites converted: compile, compile_policy_rules, test-only endpoint_allowed (3/3).

## Deviations from Plan
None of Rule 1-4. Notes:
- `*` audit: no existing single-`*` test depended on crossing `/`; no pattern had to change to `**`. Docs profile-authoring-guide.md examples (`issues/*`, `*/comments`, `my-org/*/issues`) are single-segment intent; no behavior change for them. Users with a trailing single `*` intended to span segments must now write `**` (documented behavior change).
- reverse.rs harness needed no helper extension; used `require_auth: false` and an `http://127.0.0.1:<port>` upstream (proxy still attempts TLS, so the clean control ends 502 after the listener accepts, which the test tolerates). Acceptor runs in a polling thread.
- Test-only: `#[derive(Debug)]` added to `EndpointPolicyOutcome` (public type; harmless).
- Out of scope per plan: WebSocket tunneling, CompiledUpgradeRules, h2_forward hunk (not created).

## Known Stubs
None (Task 1 temporary `path_is_ambiguous` stub replaced in e62eaecd).

## Self-Check: PASSED
Three commits exist (091c2652, e62eaecd, f38bbb81), all with DCO sign-off; nothing pushed; ROADMAP/REQUIREMENTS/PROJECT untouched.

## Post-execution: code review follow-up (orchestrator)

Independent code review found **CR-01 (Critical)**: a `#` fragment delimiter let the matched path differ
from the forwarded path (`url::Url::parse` truncates at `#`). Fixed in **75f64beb** with TDD (red:
`FAILED. 14 passed; 2 failed`, exploit reached the local origin; green: lib 323/0, `ghsa_8r33_` 16/0;
clippy + fmt clean; raw-`#` perturbation proven). Note: `261014-lgu-VERIFICATION.md` was produced BEFORE
75f64beb. Open follow-ups: WR-01 (class-level matcher/forwarder equality gate), WR-02 (`;` over-rejection),
IN-03, IN-04 — see `261014-lgu-REVIEW.md`.
