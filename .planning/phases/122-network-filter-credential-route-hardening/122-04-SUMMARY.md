---
phase: 122-network-filter-credential-route-hardening
plan: 04
subsystem: nono-proxy filter
tags: [NETH-01, NETH-02, pre-dns, no_proxy, fail-secure]
requires: ["122-03"]
provides: ["ProxyFilter::check_host_with_resolver", "ProxyFilter::check_name_only", "FilterResult::DenyResolutionFailed", "config::host_regression corpus"]
key-files:
  modified: [crates/nono-proxy/src/filter.rs, crates/nono-proxy/src/config.rs, crates/nono-proxy/src/external.rs, crates/nono-proxy/src/reverse.rs, crates/nono/src/net_filter.rs]
  created: [crates/nono-proxy/src/config/host_regression.rs]
metrics:
  completed: 2026-10-16
---

# Phase 122 Plan 04: pre-DNS name verdict and shared normalizer in the proxy Summary

The proxy now decides on the normalized name before any DNS: `check_host` delegates to `check_host_with_resolver`, which runs core `check_name` first (deny list, metadata, allowlist, un-normalizable; allow-all mode included), resolves the CANONICAL name only for allowed names, denies on lookup error or zero addresses (D-09), runs `check_resolved` for link-local and metadata IPs, and returns `resolved_addrs` only on allow. The external enterprise-proxy path uses `check_name_only` (no lookup, no D-09). `no_proxy` validation uses the same core normalizer and the single `CLOUD_METADATA_HOSTS`. `connect_upstream_tls` no longer dials the raw host when `resolved_addrs` is empty.

## Commits

| Task | Commit |
| ---- | ------ |
| 1 RED tests (recording resolver, host corpus, zero-connection, external scan) | ddb80367 |
| 2 Implementation | e0973e33 |
| 3 Perturbation evidence | docs commit following (see git log) |

## Gates

- `cargo test -p nono-sandbox-proxy --lib`: 437 passed (>= 420). `filter::` 19 tests, `config::host_regression` 6 tests.
- `cargo test -p nono-sandbox-proxy --test spiffe_integration`: 6 passed. Full `-p nono-sandbox-proxy`: all targets green.
- `cargo test -p nono-sandbox --lib`: 884 passed. `cargo fmt --all -- --check`: ok. `cargo build --workspace --all-targets`: ok.
- Cross clippy `x86_64-unknown-linux-gnu` (cross) exit 0; `x86_64-apple-darwin` (cargo-zigbuild, SDKROOT unset) exit 0.
- Perturbation rows 1-14 all red then restored; no suite gaps; `git status --porcelain crates/` empty.
- `lookup_host` has exactly one non-test call site (the closure in `check_host`); `external.rs` has 0 `filter.check_host(`.

## Decisions Made

- Added `FilterResult::DenyResolutionFailed { host }` to core (reason text "resolution failed", canonical host only). Only exhaustive match is `query_ext.rs` which already uses a wildcard; workspace builds.
- IPv6 handoff: CONNECT authority parsing (`rsplit_once(':')` on `[::1]:443`) and URL host strings already yield bracketed `[v6]`, which the normalizer accepts. Unbracketed v6 reaching the filter is denied as malformed (fail secure). Test `bracketed_ipv6_connect_target_is_classified_correctly` proves `[::1]` is allowed and `[fd00:ec2::254]` is denied with zero resolver calls. IP literals skip DNS (the literal is the resolution) but still go through `check_resolved`.
- `normalise_no_proxy_host` (used for overlap and matching) deliberately stays the lightweight lowercase normalizer: routing it through the core normalizer turned a bare `254` label into `0.0.0.254` and broke the existing bare-suffix overlap guard. Validation instead core-normalizes via `normalize_no_proxy_label` (bare IPv6 is bracketed first) and checks metadata overlap on BOTH the raw and the canonical pattern. A trailing dot is now accepted and the bare-multi-label rule applies to the canonical form (so `example.com.` is still rejected as bare multi-label; `.Example.COM.` is accepted).

## Deviations from Plan

**1. [Rule 3] Core change outside files_modified.** `FilterResult::DenyResolutionFailed` added in `crates/nono/src/net_filter.rs` (needed for the D-09 reason).

**2. [Rule 1] `ALWAYS_DENIED_HOSTS` removed** in favour of importing `nono::net_filter::CLOUD_METADATA_HOSTS`; `proxy_metadata_filter_result`, `parse_host_ip_literal` deleted as redundant (core `check_name`/`check_resolved` cover them).

**3. Perturbation rows 10/11 reinterpreted.** `validate_no_proxy_entry` has no normalizer call of its own; row 10 perturbs the shared helper, row 11 the pattern-level canonical metadata check. See evidence note.

**4. Row 2 hangs the lib test run** (a server/connect test then reaches a real upstream); run bounded by a timeout/kill and recorded as red in addition to 7 named failing tests.

**5. Plan text "accepts Example.COM." adjusted** to `.Example.COM.` / `*.Example.COM.` because bare multi-label domains remain rejected by existing policy.

Out of scope and unchanged: `oauth2.rs` token endpoint and the `external.rs` operator-configured upstream-proxy address `TcpStream::connect`. The only child-influenced host:port connect found was the `reverse.rs` fallback. `connect.rs` untouched (its 502-on-empty branch is now unreachable defence in depth).

## Known Stubs

None.

## Threat Flags

None.

## Self-Check: PASSED
