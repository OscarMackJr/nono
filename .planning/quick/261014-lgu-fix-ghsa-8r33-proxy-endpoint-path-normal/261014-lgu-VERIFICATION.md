---
phase: quick-261014-lgu
verified: 2026-10-14
status: passed
score: 5/5 must-haves verified
---

# Quick 261014-lgu Verification (GHSA-8r33 + #1828)

**Status:** passed

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | Dot-segments collapse before matching | VERIFIED | `normalize_path` uses `resolve_dot_segments` (config.rs:1404-1449); tests `ghsa_8r33_dot_segments_stage1_is_allowed/_evaluate` pass |
| 2 | Ambiguous paths denied at is_allowed, evaluate, reverse gate | VERIFIED | `path_is_ambiguous` called at config.rs:1191 (is_allowed), :1283 (evaluate, gated by `!allows_all_without_l7`), :1383 (test helper); reverse gate tests pass |
| 3 | Above-root `..` denied (not clamped) | VERIFIED | `path_is_ambiguous` returns `resolve_dot_segments(..).1` (config.rs:1484); the perturbation below proves it is exercised |
| 4 | Unconstrained routes keep pass-through; benign encodings not flagged | VERIFIED | `ghsa_8r33_endpoint_policy_without_l7_rules_ignores_ambiguity`, `..._allows_normal_paths` pass |
| 5 | `*` stops at `/`, `**` crosses | VERIFIED | `GlobBuilder...literal_separator(true)` at config.rs:1171, 1334, 1389 and query_ext.rs:418; tests pass |

## Test runs (run by verifier)
- `cargo test -p nono-sandbox-proxy ghsa_8r33_`: exit 0, 15 passed, 0 failed (12 config, 3 reverse).
- `cargo test -p nono-sandbox-cli ghsa_8r33_`: 1 passed (`query_ext::tests::ghsa_8r33_single_wildcard_rejects_multi_segment`). The other binaries report 0 tests, but one test did run.

## Perturbation (independent)
`git status --short crates/` was clean beforehand. I neutralized the escape flag at config.rs:1484 (`false && resolve_dot_segments(&decoded).1`). Three tests failed:
- `config::tests::ghsa_8r33_above_root_escape_denied_at_both_sites`
- `config::tests::ghsa_8r33_path_is_ambiguous_flags_above_root_escape`
- `reverse::tests::ghsa_8r33_gate_denies_above_root_escape_incl_base_path_upstream`

The other 12 tests passed. The above-root check is therefore covered at unit level, at both match sites, and end-to-end through the reverse.rs gate.
I restored with `git checkout -- crates/`. `git status --short crates/` is empty afterwards. Nothing was committed.

## Anti-patterns
No TBD/FIXME markers were seen in the touched regions. The scope guard holds: there is no `CompiledUpgradeRules` and no WebSocket code.

## Not re-run
Clippy, fmt and the full-suite gates were not re-run. They are executor claims only.

## Gaps
None.
