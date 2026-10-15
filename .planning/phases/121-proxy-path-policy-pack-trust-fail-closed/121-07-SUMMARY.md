---
phase: 121-proxy-path-policy-pack-trust-fail-closed
plan: 07
subsystem: pack-trust
tags: [pack-trust, groups-json, fail-closed, nono-cli]
requires: ["121-01"]
provides:
  - "load_package_groups verifies pack trust before merging groups.json"
affects: [crates/nono-cli/src/policy.rs, crates/nono-cli/src/query_ext.rs]
key-files:
  modified: [crates/nono-cli/src/policy.rs, crates/nono-cli/src/query_ext.rs]
decisions:
  - "groups.json must be a lockfile artifact, pass profile_runtime::verify_pack_trust, and its single-read bytes are re-hashed against the lockfile sha256 before parsing"
requirements-completed: [UPSEC-01]
completed: 2026-10-15
---

# Phase 121 Plan 07: groups.json folded into pack-trust Summary

`load_package_groups` no longer merges a pack's `groups.json` unless it is a lockfile artifact, the pack passes `verify_pack_trust` (plan 01), and the bytes parsed (one read) hash to the lockfile value; lockfile read/parse errors now propagate instead of `Err(_) => return Ok(())`.

## Commits
- 89af0c1b `test(121-07)`: five tests (RED)
- 2488e5d0 `fix(121-07)`: verified load_package_groups + query_ext mirror test (GREEN)

## Red evidence (unchanged code, 89af0c1b)
`cargo test -p nono-sandbox-cli --bin nono -- policy::tests::load_package_groups_` -> `running 5 tests`, exit 101, `1 passed; 4 failed`:
- FAILED: rejects_groups_json_without_trust_bundle, rejects_groups_json_not_in_lockfile, rejects_groups_json_with_tampered_bytes, rejects_corrupt_lockfile (old code merged groups / swallowed the error, returning Ok)
- ok: accepts_missing_lockfile
Tests call `load_package_groups` directly on a fresh Policy; env via `lock_env` + `EnvVarGuard` (restored).

## Green
- `-- policy::tests::load_package_groups_ query_ext::tests::diagnostic_matcher_star_stops_at_slash`: `running 6 tests`, 6 passed, exit 0.
- `-- policy::tests` broader: 112 passed, 0 failed, exit 0 (no baseline failures hit in this filter).

## Gates
| Gate | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` | exit 0 |
| `cross clippy --workspace --target x86_64-unknown-linux-gnu ...` (Docker 29.7.2) | exit 0 |
| `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin ...` (SDKROOT unset) | exit 0 |
`git status --porcelain crates/` empty.

## Deviations from Plan
None in code. Notes:
- The tampered-bytes test is rejected at verify_pack_trust's artifact hash check (before the re-hash), so the post-verification re-hash (TOCTOU mitigation T-121-22) is defense in depth and not independently exercised by a test.
- query_ext already had `ghsa_8r33_single_wildcard_rejects_multi_segment`; the plan's requested `diagnostic_matcher_star_stops_at_slash` (`/v1/*`) was added anyway.
- No new cfg(target_os) code touched; cross-target clippy was run regardless and passed.

## Not run / limits
- No genuinely signed pack fixture exists, so the positive path (a validly signed pack's groups.json still merges, including Sigstore crypto) is untested; carry-forward manual UAT, same as plan 01.
- Behavior change: packs with groups.json but no `groups.json` lockfile artifact or no trust bundle now fail policy load until `nono pull <ref> --force`.
- Self-check is not security evidence.

## Self-Check: PASSED
policy.rs, query_ext.rs modified; commits 89af0c1b and 2488e5d0 exist. STATE.md / ROADMAP.md untouched.
