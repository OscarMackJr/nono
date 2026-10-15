---
phase: 121-proxy-path-policy-pack-trust-fail-closed
plan: 02
subsystem: proxy-endpoint-policy
tags: [nono-proxy, endpoint-policy, regression-corpus, tests]
requires: []
provides:
  - "config/endpoint_regression.rs literal-verdict corpus over is_allowed + evaluate + forward_path_matches_policy"
affects: [crates/nono-proxy/src/config.rs]
key-files:
  created: [crates/nono-proxy/src/config/endpoint_regression.rs]
  modified: [crates/nono-proxy/src/config.rs]
decisions:
  - "Tasks 1-3 landed in one commit: the corpus, explicit-policy and gate tables are one file and were gated together"
requirements-completed: [UPSEC-02]
completed: 2026-10-15
---

# Phase 121 Plan 02: Endpoint-policy regression corpus Summary

A `#[cfg(test)]` sibling module holds 39 hand-derived literal-verdict rows run against both `CompiledEndpointRules::is_allowed` and `CompiledEndpointPolicy::evaluate` with a third agreement loop, plus 8 explicit-policy shape tests and 14 forward-path-gate rows whose literal wire paths are tied to the real `url` crate.

## Commit
- 7d590094 `test(121-02)`: corpus module + one-line `mod endpoint_regression;` declaration in config.rs (4 lines added incl. cfg/allow attributes). No production code and no public API changed.

## Coverage
- Atoms: %2e, %2E, .%2e, %2f, %2F, backslash, %5c, `;`, %3b, %00, %0a, %7f, %23, %25, %252e (Ambiguous); %FF, `...`, %70 (allow).
- Dot segments in-root (allow), leaving prefix (NoMatch), above-root (4 rows, Ambiguous), `//` alone (allow) and `//` with `..` (Ambiguous), fragment (2 rows), query exemption (2 rows), `*` stops at `/`, method case/wildcard/second-rule rows.
- Teeth rule: every Ambiguous row uses a rule that matches the normalized form (`/v1/**` or `/**`), and the evaluate loop asserts the label `endpoint_policy.ambiguous_path` for Ambiguous and `endpoint_policy.default` for NoMatch (so a NoMatch deny cannot masquerade as an ambiguity deny, or vice versa).
- Empty rule set allow-all bypass pinned as its own test on both evaluators, and on the explicit-policy path.
- Gate: equal/query/base-path/`./`/trailing slash/encoded dot (accept); fragment truncation, `//..`, backslash rewrite, tab removal, wrong segment, base boundary (`/apix`), missing base, unparseable upstream (reject). `gate_wire_literals_equal_url_crate_output` re-parses the url-derived rows with `url::Url` (path plus `?query`, as `parse_upstream_url` does) and asserts the literal equals it (10 rows checked).

## Verification actually run
- `cargo test -p nono-sandbox-proxy --lib -- config::endpoint_regression config::tests::wr01 config::tests::ghsa`: `running 34 tests`, `34 passed; 0 failed` (14 new + 20 pre-existing). Run before the amend of the commit message; no code changed after.
- `cargo fmt --all -- --check`: OK. `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: Finished, no warnings (Windows host only; cross-target not required per plan, config.rs has no cfg(target_os)).
- Grep checks: 0 occurrences of "ghsa" in the new file; no `pub fn`/`pub(crate) fn`.

## Not done / honest notes
- The hand-derived literals all matched the code on the first run; no literal was adjusted to fit the code. That also means no row was observed RED. Teeth (control removed flips the row) are plan 09's job and were NOT demonstrated here.
- Two gate rows (`encoded_dot_resolved_by_both`, `trailing_slash_normalizes_equal`) accept: the gate compares matcher-normalized forms, so equal-after-normalization is true by design; the ambiguity control, not the gate, denies the encoded dot.
- Existing tests in config.rs `mod tests` cover overlapping seeds; they were left untouched (not consolidated away).

## Deviations from Plan
None of substance. Tasks 1-3 committed as one commit rather than three.

## Known Stubs
None.

## Self-Check: PASSED
Both files exist, commit 7d590094 exists. This self-check is not security evidence.
