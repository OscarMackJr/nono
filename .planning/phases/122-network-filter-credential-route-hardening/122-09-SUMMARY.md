---
phase: 122-network-filter-credential-route-hardening
plan: 09
subsystem: nono-proxy rate limiting
tags: [NETH-05, "#1428", fail-secure, D-14]
requires: ["122-08"]
provides: ["ProxyConfig.route_rate_limits + validate_route_rate_limits", "RouteRateLimiter (GCRA token bucket, bounded delay then 429)", "rate limit gate at all three reverse-proxy handler sites"]
key-files:
  created: [crates/nono-proxy/src/rate_limit.rs]
  modified: [crates/nono-proxy/src/lib.rs, crates/nono-proxy/src/config.rs, crates/nono-proxy/src/reverse.rs, crates/nono-proxy/src/server.rs, ../nono-py/src/proxy.rs, .planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md]
metrics:
  completed: 2026-10-16
---

# Phase 122 Plan 09: NETH-05 per-route rate limiting Summary

Per-route rate limiting (upstream #1428, adapted to fork style): limits live in `ProxyConfig.route_rate_limits` (a `#[serde(default)]` map keyed by route prefix, no `RouteConfig` change). A GCRA token bucket per route delays a request up to 2 s when a token is near, otherwise answers 429 with `Retry-After`, an audit entry "rate limited: route '<id>'" and no upstream connection. Bad config (zero or over-cap rpm/burst, key naming no configured route) fails `server::start` closed.

## Commits

| Step | Repo | Commit |
| ---- | ---- | ------ |
| Task 1 RED tests + stubs | nono | bfb05b8a |
| Task 2 implementation | nono | 908ec931 |
| Task 2 nono-py literal fix | nono-py (branch 44-broker-ffi-lockstep) | 55c9509 |
| Gate-order source-scan test | nono | 1d4a44f6 |
| 429 CRLF fix + test tidy | nono | f02527ce |
| Bounded-delay path test | nono | 4ea9749a |
| config -> start -> handler test | nono | 3618b94f |
| Task 3 perturbation evidence | nono | 43e82d32 |

## Gates

- `cargo test -p nono-sandbox-proxy`: lib 471 passed (floor 430), 4 passed, `--test spiffe_integration` 6 passed. `rate_limit::` 9 tests; `neth05` 4 reverse tests; 8 config rate-limit tests; 2 server tests.
- Pre-change RED: 6 of 9 `rate_limit::`, 5 `config::`, 2 `reverse::` failed on assertion against the stubs; the rest are green-by-design controls (listed in the evidence file).
- Perturbation: 21 rows (1-6, 7, 7a, 7b, 7b2, 7c, 8, 9, 9b, 9c, 10-15) all red then restored; `git status --porcelain crates/` clean after each. Rows 12/13 were first green (suite gap) and were closed by a new test, then re-run red.
- `cargo fmt --check`, workspace clippy `-D warnings -D clippy::unwrap_used --all-targets`, `cargo build --workspace --all-targets` ok. Cross clippy x86_64-unknown-linux-gnu exit 0; x86_64-apple-darwin (cargo-zigbuild, SDKROOT unset) exit 0.
- `cargo check` in `../nono-py` exits 0; `Cargo.lock` drift reverted; nono-py tree clean.

## Deviations

- [Design] The three handler sites call one shared helper `enforce_route_rate_limit` (single audit/429 implementation) rather than three inline `acquire` calls. The plan acceptance "`acquire` appears at all three sites" is met through the helper; the new source-scan test `reverse_handlers_rate_limit_after_gate_before_check_host` asserts exactly one helper call per handler, ordered forward-path gate < limiter < `check_host(`.
- [Design] The limiter is passed through a new `ReverseProxyCtx.rate_limiter` field (7 test literals plus the server literal edited) and built into server state from `config.route_rate_limits`. The injectable clock is `std::time::Instant` passed to `acquire_at` (no `tokio` `test-util` feature added).
- [Rule 1 - Bug] The first 429 response used bare LF line endings (introduced by my own scripted edit); caught in review, fixed to CRLF in f02527ce with an assertion.
- Added tests beyond the plan: bounded-delay forward test, source-scan order test (SPIFFE handlers cannot be driven without SPIRE), server start-through test, `start_rejects_bad_route_rate_limits`.
- Two intermediate commits (1d4a44f6, f02527ce) were created while a `&&` chain masked a clippy/test failure; both were fixed in the immediately following commit and the final tree passes every gate.
- The 429 uses the existing `NetworkAuditDenialCategory::EndpointPolicy`; no new variant was added to the core enum (avoids FFI exhaustive-match breakage).
- Scripted edits briefly converted three files to CRLF; restored to LF before the first commit that touched them (index is `eol=lf`).
- Commit trailer used `Co-Authored-By: Claude Sonnet 5.5` per the session attribution instruction.

## Decisions later plans need

- Plan 10 (profile plumbing): populate `ProxyConfig.route_rate_limits` (BTreeMap keyed by route prefix; `RouteRateLimitConfig { requests_per_minute, burst }`; JSON accepts omitted `burst`, defaulting to `min(rpm, 600)`; `deny_unknown_fields`). Caps: rpm 1..=6000, burst 1..=600, max delay 2 s. Call `nono_proxy::config::validate_route_rate_limits` for early profile-load errors if desired; `server::start` already enforces it. Keys are matched after `trim_matches('/')`.
- Release notes (plan 11): per-route rate limiting for the reverse proxy (`ProxyConfig.route_rate_limits`, serde default empty = unlimited, `Retry-After` on 429, audit reason "rate limited: route '<id>'", route id only); a bad limit config now fails proxy start. `ProxyConfig` gains `route_rate_limits`.
- Binding repos: nono-py `ProxyConfig::new` literal updated (commit 55c9509, local only, not pushed). nono-ts and `bindings/c` have no exhaustive `ProxyConfig` literal (re-grepped; none reference `enable_network_audit` either).
- The limiter runs after auth, so unauthenticated requests never consume a route's budget.

## Known Stubs

None.

## Threat Flags

None. T-122-09-01 maps to rows 1-6, 15; T-122-09-02 to rows 7-8, 12-13; T-122-09-03 to rows 10, 14; T-122-09-04 to rows 9-9c, 11; T-122-09-05 by construction (std Mutex held only in the synchronous `acquire_at`, checked/saturating Duration math; fallbacks unreachable with validated inputs, accepted gap noted in evidence).

## Self-Check: PASSED

Commits bfb05b8a, 908ec931, 1d4a44f6, f02527ce, 4ea9749a, 3618b94f, 43e82d32 present in nono; 55c9509 in nono-py; `git status --porcelain crates/` clean; STATE.md and ROADMAP.md untouched.
