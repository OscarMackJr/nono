---
phase: 122-network-filter-credential-route-hardening
plan: 08
subsystem: nono-proxy oauth2 + audit toggle
tags: [NETH-05, "#1976", "#1913", "#1682", "#1766", fail-secure]
requires: ["122-07"]
provides: ["chunked-aware token response reader for both OAuth2 exchanges", "ProxyConfig.enable_network_audit wired to --no-audit"]
key-files:
  modified: [crates/nono-proxy/src/oauth2.rs, crates/nono-proxy/src/config.rs, crates/nono-proxy/src/server.rs, crates/nono-cli/src/proxy_runtime.rs, crates/nono-cli/src/launch_runtime.rs, crates/nono-cli/src/proxy_command.rs, ../nono-py/src/proxy.rs, .planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md]
metrics:
  completed: 2026-10-16
---

# Phase 122 Plan 08: NETH-05 proxy Summary

Client-credentials and jwt-bearer token exchanges now share one `token_response_body` helper that honours `Transfer-Encoding: chunked` via the existing `reverse::decode_chunked_body` (#1976). `--no-audit` now turns the proxy network audit log off through `ProxyConfig.enable_network_audit` (#1682). #1913 is pinned by a regression test; #1766 is SKIP.

## Commits

| Step | Repo | Commit |
| ---- | ---- | ------ |
| Task 1 RED tests + config stub | nono | aea27bc2 |
| Task 2 implementation | nono | 4a44bccf |
| Task 2 nono-py literal fix | nono-py (branch 44-broker-ffi-lockstep) | 8ba17c8 |
| Task 3 perturbation evidence | nono | 0acda825 |

## Gates

- `cargo test -p nono-sandbox-proxy --lib`: 447 passed (plan floor was 420); `--test spiffe_integration`: 6 passed; `proxy_runtime::` + `proxy_command::` (`--bin nono`): 62 passed.
- Pre-change RED: 3 chunked tests + `network_audit_toggle_controls_audit_log_allocation` failed on assertion. D-04 exceptions: #1913 test (green by design), the oversize-chunk characterization, and the config default test.
- Perturbation: 10 rows (1, 1b, 1c, 2, 3, 4, 5, 6, 7, 8) all red then restored except row 2 (accepted gap: decoded-size check is unreachable because the raw cap in `read_http_response` fires first; kept as defence in depth). Row 8 shows the #1913 test turning red. `git status --porcelain crates/` clean.
- `cargo fmt --check`, workspace clippy `-D warnings -D clippy::unwrap_used --all-targets`, `cargo build --workspace --all-targets`: ok. Cross clippy x86_64-unknown-linux-gnu (cross) exit 0; x86_64-apple-darwin (cargo-zigbuild, SDKROOT unset) exit 0.
- `cargo check` in `../nono-py` exits 0. It rewrote `../nono-py/Cargo.lock` (unrelated dbus entries dropped); that drift was reverted with `git checkout -- Cargo.lock`, nono-py tree is clean.

## Deviations

- [Rule 3 - blocking] `crates/nono-cli/src/proxy_command.rs` and `launch_runtime.rs` were also edited. `ProxyLaunchOptions` gained `audit_disabled: bool` (Default false = audit on, fail-secure) because `ProxyLaunchOptions` is built with an exhaustive literal in `proxy_command.rs`, and `no_audit` lives on `RunArgs`, so `launch_runtime.rs` sets it after `prepare_proxy_launch_options`. The plan acceptance "proxy_command.rs untouched" is therefore relaxed to "the WR-12 drain in proxy_command.rs is untouched": only the 2-line `audit_disabled: false` literal field was added. #1766 stays SKIP.
- `reverse::decode_chunked_body` and `parse_capture_response_headers` were already `pub`; reverse.rs was NOT edited.
- Added CLI test `test_build_proxy_config_maps_audit_disabled_to_enable_network_audit` (needed for perturbation row 7).
- The malformed/truncated chunk error is a fixed class message containing "chunked"; no body or header value appears in any error.
- Commit trailer used `Co-Authored-By: Claude Sonnet 5.5` (per the session attribution instruction) rather than the Opus line in the plan prompt.

## Decisions later plans need

- Release notes (plan 11): OAuth2 token endpoints answering with `Transfer-Encoding: chunked` now work for both client-credentials and jwt-bearer; `nono run --no-audit` no longer allocates the proxy audit buffer (so no "audit buffer full" warnings); `ProxyConfig` gains `enable_network_audit` (serde default true).
- Binding repos: `ProxyConfig` literals without a `..Default` spread break on new fields. nono-py `proxy.rs` `ProxyConfig::new` was the only exhaustive literal (nono-ts and bindings/c have none); `policy.rs` spreads. The nono-py commit 8ba17c8 is local-only on `44-broker-ffi-lockstep`, not pushed.
- `ProxyHandle::drain_audit_events` returns an empty Vec when audit is disabled.
- #1766 SKIP: it conflicts with the WR-12 standalone-proxy audit drain, which is untouched.

## Known Stubs

None.

## Threat Flags

None. T-122-08-01 mapped to rows 1-4 (row 2 gap noted), T-122-08-02 to row 3, T-122-08-03 untouched drain, T-122-08-04 to row 8.

## Self-Check: PASSED

Commits aea27bc2, 4a44bccf, 0acda825 present in nono; 8ba17c8 in nono-py; `git status --porcelain crates/` clean; STATE.md and ROADMAP.md untouched.
