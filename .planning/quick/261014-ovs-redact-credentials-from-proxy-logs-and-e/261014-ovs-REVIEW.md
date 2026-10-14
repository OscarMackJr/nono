---
reviewed: 2026-10-14
depth: standard
scope: 29826860, 1624b169 (crates/nono-proxy/src/reverse.rs, oauth2.rs, route.rs, server.rs)
findings: {critical: 0, warning: 4, info: 7}
status: no_critical
---

# Code Review: quick task 261014-ovs (WR-02 credential redaction)

Reviewer output returned inline; this is the orchestrator's record. No Critical: every sink the commits touched
is redacted; no control-flow change beyond message text. Verifier passed independently (261014-ovs-VERIFICATION.md).

## Warnings (open follow-ups)
- **WR-A latent Debug leaks (outside the diff):** `.field("token_url", ..)` raw in oauth2.rs:60
  (`OAuth2ExchangeConfig`), :492 (`SpiffeAssertionTokenCache`), config.rs:1672 (`OAuth2Config`);
  `.field("upstream", ..)` raw in route.rs:132 (`LoadedRoute`); derived Debug on `RouteConfig` (~config.rs:527).
  No non-test `{:?}` caller today. Fix: route through `strip_userinfo` or print host+path only; add userinfo
  assertions to the Debug tests.
- **WR-B `strip_userinfo` scheme-less fallback** (reverse.rs ~1250-1266) splits on the first `://` anywhere:
  `api.example.com/x?next=https://u:SECRET@h` keeps the query value. route.rs:227 hits exactly this malformed
  case. Fix: accept a scheme only if it matches `^[A-Za-z][A-Za-z0-9+.-]*$`; else print `[invalid upstream]`.
- **WR-C percent-encoded phantom not searched in log captures**: needles are `[REAL, PHANTOM]` only. Add
  `pct_all(PHANTOM, true/false)` needles to `assert_run_clean` and an encoded-phantom url_path request.
- **WR-D untested error sites**: `exchange_jwt_assertion` (oauth2.rs ~629-691), SPIFFE handlers' RedactedTarget
  audit paths, header/basic_auth/require_auth failure paths (correct by inspection; mirror tested sites).

## Info
- IN-01 double-encoded phantom (`%2561..`) not recognised — not exploitable (not a valid credential); loop-decode
  to a fixed point (cap 3).
- IN-02 helper edge cases correct (empty token, mixed-case hex, lossy decode, service-segment phantom).
  Over-redaction: whole segment dropped; audit paths lose their query.
- IN-03 `wr02_route_upstream_userinfo_not_logged` non-vacuity satisfied by an unrelated event; assert the
  "Loading route" event was captured.
- IN-04 capture harness is thread-local (`set_default`) — sound only on current-thread `#[tokio::test]`; `drive()`
  re-emits the handler-error debug itself (server.rs test covers the real sink).
- IN-05 dead `_token_url` param on `validate_token_url_scheme` (oauth2.rs:304) — remove.
- IN-06 `strip_userinfo`/`RedactedTarget` belong in a neutral `redact.rs`, not reverse.rs.
- IN-07 **CONFIRMED pre-existing functional bug, out of scope**: `http://` upstreams are accepted
  (`parse_upstream_url`, `extract_host_port`) but every forwarding handler dials via `connect_upstream_tls`
  (rustls only, no plaintext branch) — an `http://host` route attempts TLS on port 80 and fails. Fix later:
  reject `http` at load, or add a loopback-only plaintext branch (fail-secure).
