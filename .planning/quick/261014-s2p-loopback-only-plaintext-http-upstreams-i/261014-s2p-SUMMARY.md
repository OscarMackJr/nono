---
phase: quick-261014-s2p
plan: 01
status: complete
requirements: [S2P-HTTP-UPSTREAM]
commits: [6119ca29]
files_modified:
  - crates/nono-proxy/src/reverse.rs
  - crates/nono-proxy/src/route.rs
completed: 2026-10-14
---

# Quick 261014-s2p: loopback-only plaintext http upstreams

One scheme-aware `connect_upstream` replaces the three `connect_upstream_tls` call sites. `http://` upstreams are dialled in plaintext only when every address in the validated dial set is loopback. `https://` is unchanged.

## What changed
- `reverse.rs`: `UpstreamScheme`, `is_local_only_target`, `validate_http_upstream_target`, `http_dial_set`, `format_host_header`, `UpstreamStream` (Tls/Plain with AsyncRead/AsyncWrite delegation), `connect_upstream`. `parse_upstream_url` and `resolve_upstream_target` now return the scheme (4-tuple).
- The validated slice is the dialled slice (no re-resolution). Validation runs before any socket opens, so refusal precedes credential injection and any write. The refusal reason names the host only.
- An unresolved hostname with no literal IP is refused and never re-resolved. `::ffff:127.0.0.1` is deliberately rejected (fail closed).
- `route.rs`: `reject_non_loopback_http_literal` rejects `http://` literal non-loopback IPs at load (advisory). The connect gate is authoritative.
- Host header uses `format_host_header` for both schemes. This is a deliberate non-default-port correction (the port was never sent before); default-port https output is unchanged.

## Verification
- TASK1_OK: RED showed `s2p_e2e_http_loopback_route_reaches_plaintext_origin` FAILED (TLS ClientHello arrived at the plaintext origin; the 10s guard did not need to fire). 13 s2p_ tests failed, 4 passed.
- TASK2_OK: proxy suite 376 passed, 0 failed; 17 s2p_ tests ok; wr01_ structural tests and existing https e2e green.
- TASK3_OK: clippy `--workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean, `cargo fmt --all -- --check` clean.
- Extra: `nono-sandbox-cli --bin nono network_policy` ran 50 tests, all passing.

## Perturbation proofs (single file restored with `git checkout --`; `git status --short crates/` empty afterwards)
- (a) `is_local_only_target` returns `true`: 8 failed, including `s2p_http_rejects_*` (non_local_hostname, link_local, poisoned_mixed, unspecified, v4_mapped), both `s2p_connect_http_refuses_*` and `s2p_e2e_http_non_loopback_literal_refused_before_connect`.
- (b) `connect_upstream` matches `Https` regardless of scheme: 5 failed, including `s2p_e2e_http_loopback_route_reaches_plaintext_origin`, `s2p_e2e_http_ipv6_loopback_route`, both `s2p_connect_http_refuses_*` and the non-loopback e2e.

## Deviations
- The load-time check uses the `url::Host` enum instead of bracket-stripped string parsing (same result, no string handling). The connect-time fallback in `http_dial_set` does the bracket stripping.
- e2e tests build routes via `RouteStore::from_loaded_routes`, because `RouteStore::load` now rejects literal non-loopback http IPs and the connect-time refusal must be exercised independently.
- No other deviations. The DCO sign-off is `Oscar Mack Jr`, as instructed. Nothing pushed. No cfg-gated Unix code touched (Docker cross-target clippy not run).

## Known Stubs
None.

## Self-Check: PASSED
Commit 6119ca29 exists; both files modified; tree clean.
