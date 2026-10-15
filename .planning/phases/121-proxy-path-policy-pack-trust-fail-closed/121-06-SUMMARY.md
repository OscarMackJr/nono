---
phase: 121-proxy-path-policy-pack-trust-fail-closed
plan: 06
subsystem: nono-proxy
tags: [wr-03, url_path, fail-closed, credential-load, UPSEC-02]
requires: [121-02]
provides:
  - load-time rejection of path-shaping url_path pattern/replacement
  - load-time rejection of credentials that shape the substituted path
  - loopback http literal verdict table
key-files:
  modified:
    - crates/nono-proxy/src/config.rs
    - crates/nono-proxy/src/credential.rs
    - crates/nono-proxy/src/route.rs
decisions:
  - "D-22 interpretation: a '/' in the credential is allowed; an introduced empty, '.' or '..' segment (or any path_is_ambiguous atom) is rejected"
metrics:
  tasks: 3
  completed: 2026-10-15
---

# Phase 121 Plan 06: url_path load-time fail-closed (WR-03) Summary

The proxy now refuses to start when a url_path `path_pattern` / `path_replacement` is path-shaping (D-11), and `CredentialStore::load` refuses a credential whose substitution into the replacement would shape the upstream path (D-22). Errors name the route and the class only.

## Commits
- 72c7eaa8 fix(121-06): reject path-shaping url_path pattern/replacement at load (D-11)
- 3b9ea039 fix(121-06): validate substituted url_path at credential load (D-22)
- Task 3 (gates) made no file changes.

## What was built
- `config.rs`: `validate_url_path_templates` called from `RouteConfig::validate` (UrlPath only). Requires exactly one `{}` in pattern and effective replacement (replacement falls back to pattern like `transform_url_path`), then probes with `{}`->`x` against `path_is_ambiguous` (single atom source), `.`/`..` segments, and interior empty segments (trailing `/` allowed). Shared helpers `url_path_empty_segments` / `url_path_has_dot_segment` are `pub(crate)`.
- `credential.rs`: `validate_substituted_url_path` in `CredentialStore::load` (UrlPath branch, after secret read, before store insert). Probe and baseline are `Zeroizing`. Rejects: `path_is_ambiguous(probe)`, any `.`/`..` segment, more empty segments than the `x`-placeholder form, and a `?` in the secret.
- `route.rs`: `s2p_reject_non_loopback_http_literal_verdict_table` (127.0.0.1, 127.0.0.1:8080, [::1], localhost, example.com, https -> Ok; 192.0.2.1, 0.0.0.0, [::] -> Err).

## D-22 interpretation (flag to operator)
D-22's "adds a new path segment" clause is enforced as "no introduced segment may be empty, `.` or `..`" plus the `path_is_ambiguous` atoms. Rejecting every `/` would contradict the base64 requirement in the same decision (`abc/def+ghi==` loads, tested).

## Test evidence
RED shown by temporarily disabling each call site (then restored):
- config: with the validate call disabled, `wr03_url_path_rejects_path_shaping_replacement` and `..._pattern` FAILED (2 passed / 2 failed of 4).
- credential: with the load call disabled, `wr03_load_error_never_contains_credential` and `wr03_path_shaping_credentials_fail_closed` FAILED (2 of 4 run failed).
GREEN: `config::tests::wr03` 4 passed; `credential::tests::wr03` (3) + `route::tests::s2p_reject` (1) = 4 passed. Full `cargo test -p nono-sandbox-proxy --lib`: 406 passed, 0 failed (after both tasks; 402 after task 1).
Gates: `cargo fmt --all -- --check` OK; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean (this also compiles nono-cli; bindings/c is part of the workspace). No `cfg(target_os)` in config.rs/credential.rs/route.rs, so cross-target clippy not required (not run).

## Deviations from Plan
1. [Rule 1 - test expectation] Plan listed credential `..` as failing for `/bot{}/getMe`; there `..` is glued to `bot` (`/bot../getMe`) and is not a dot segment, so it correctly loads. The reject table runs against `/{}/getMe` where `{}` is a whole segment; a separate assertion documents the glued case loads.
2. [Rule 2] Added `?` in the credential as a rejection (query injection into the path); not in the plan, base64 unaffected.
3. A url_path route with no `path_pattern` is not rejected at load (reverse.rs already errors per request); not changed to avoid regressing existing configs.

## Known limits
- Not exercised here: teeth against the live forwarder (deferred to plan 09 per plan). `wr02_audit_reason_lacks_phantom` did not flake.
- Self-check is not security evidence.

## Self-Check: PASSED
Both commit hashes exist in `git log`; three modified files present; STATE.md / ROADMAP.md untouched.
