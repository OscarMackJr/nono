---
phase: 122-network-filter-credential-route-hardening
plan: 10
subsystem: nono-cli profile / proxy_runtime
tags: [neth-05, rate-limit, profile, schema, nono-py]
requires: [122-09]
provides:
  - "CustomCredentialDef.rate_limit (Option<nono_proxy::rate_limit::RouteRateLimitConfig>)"
  - "load-time bound validation (route id + field only) on every profile loader"
  - "ProxyConfig.route_rate_limits populated from active custom credentials"
  - "schema entry RouteRateLimitConfig"
affects: [122-11]
key-files:
  modified:
    - crates/nono-cli/src/profile/mod.rs
    - crates/nono-cli/src/network_policy.rs
    - crates/nono-cli/src/proxy_runtime.rs
    - crates/nono-cli/data/nono-profile.schema.json
    - .planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md
decisions:
  - "Validation lives in validate_profile_custom_credentials (via new validate_custom_credential_rate_limit), reached from parse_profile_file, parse_profile_bytes and finalize_profile; caps are the proxy crate's MAX_RATE_LIMIT_* (no re-declared constants)."
  - "Mapping only covers credentials that are active routes (all_credentials); an inactive credential's limit is not mapped, since the proxy validator rejects limits naming no configured route."
  - "merge_custom_credential_def: child.rate_limit.or(base.rate_limit) (silence inherits, matching other fields)."
metrics:
  tasks: 3
  completed: 2026-10-16
---

# Phase 122 Plan 10: Profile rate-limit plumbing Summary

Profiles can declare `rate_limit: { requests_per_minute, burst? }` on a custom credential; bounds are validated at profile load (error names the route id and field only), mapped into `ProxyConfig.route_rate_limits` keyed by route prefix, and described in the profile JSON schema. nono-py still compiles with no edit.

## Tasks and commits (nono)

| Task | Commit | Notes |
|------|--------|-------|
| 1 RED tests + stub field + nono-py baseline | c8a6f63b | 5 of 9 new tests red on assertion; nono-py baseline green |
| 2 validation, mapping, schema | adc0e815 | all neth05 green |
| 3a extra load-path tests | 378c2e42 | bytes / raw file / finalize / merge |
| 3b misspelled-key test (closed row 6b gap) | 2b8e353b | |
| 3c perturbation evidence | 66480314 | 15 rows, all restored |

nono-py: no commits, no edits (`git status --porcelain` empty; Cargo.lock reverted after each `cargo check`).

## Gates

- `profile::` 345 passed; `proxy_runtime::` 50 passed; `network_policy::` 55 passed (each >= 1 test, exit 0).
- `cargo fmt --all -- --check` ok; `cargo build --workspace --all-targets` ok; native clippy `--workspace --all-targets -D warnings -D clippy::unwrap_used` ok.
- `cross clippy --target x86_64-unknown-linux-gnu` exit 0; `cargo-zigbuild clippy --target x86_64-apple-darwin` (SDKROOT unset) exit 0.
- `cargo check` in `../nono-py` exit 0 before and after.
- `git status --porcelain crates/` empty.

## Deviations from Plan

**1. [Rule 3 - Blocking] 46 `CustomCredentialDef { .. }` literals needed `rate_limit: None`** (D-01 no-Default compile guard, by design). Added across profile/mod.rs, network_policy.rs, proxy_runtime.rs tests via a mechanical sed on the literal opener; merge function given the real inherit logic. Landed in the Task 1 commit because it is required to compile.

**2. [Plan wording] Validation placed in `validate_profile_custom_credentials` through a new helper, not inside `validate_custom_credential`** - same function the plan names; all three loaders reach it.

**3. [Test-gap closure] Row 6b was first green** (unknown key beside `rate_limit` silently ignored would leave a route unlimited). Added `neth05_misspelled_rate_limit_key_is_a_load_error`; re-run red.

No schema code generation was involved: `nono-profile.schema.json` is hand-maintained (no typify step for it), so it was hand-edited and checked by the existing schema tests.

## Decisions later plans need

- Plan 11 release notes: profiles gain `network.custom_credentials.<name>.rate_limit { requests_per_minute (1..=6000), burst (1..=600, optional, defaults to min(rpm, 600)) }`; bad values fail profile load (`nono profile validate`) naming the route and field; typos beside it are load errors; platform_overrides/extends inherit the base limit when the override is silent; the proxy still re-validates at start. Built-in network-policy credentials do not support a rate limit (CLI profile custom credentials only).
- No RouteConfig change and no new data model (D-26); nono-ts and bindings/c untouched.

## Known Stubs

None.

## Threat Flags

None. T-122-10-01..04 map to perturbation rows 1-2c, 2/2c, 5, and the nono-py check.

## Self-Check: PASSED

Commits c8a6f63b, adc0e815, 378c2e42, 2b8e353b, 66480314 present; `git status --porcelain crates/` clean; STATE.md and ROADMAP.md untouched.
