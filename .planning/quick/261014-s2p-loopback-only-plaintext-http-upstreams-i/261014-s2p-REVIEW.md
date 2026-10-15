---
reviewed: 2026-10-14
depth: standard
scope: 6119ca29 (crates/nono-proxy/src/reverse.rs, route.rs)
findings: {critical: 0, warning: 2, info: 6}
status: no_critical
---

# Code Review: quick task 261014-s2p (loopback-only http upstreams)

Reviewer output returned inline (read-only, parallel with the verifier); orchestrator's record. No Critical: no
path sends plaintext to a non-loopback address — the dialled slice is the validated slice, the TLS-path
re-resolve is reachable only from the Https arm, empty/mixed/unspecified/v4-mapped sets are refused, static
credentials are injected only after connect returns Ok. UpstreamStream delegation correct. No public IPs in tests;
every s2p e2e bounded by the 10s guard.

## Warnings
- **W-1 FIXED in 64a468d9:** SPIFFE and SPIFFE-assertion routes minted a credential (SPIRE Workload API fetch /
  RFC 7523 exchange) BEFORE the http scheme check, which ran only at connect — an `http://api.example.com`
  SPIFFE route minted on every request and then 502'd. Nothing reached the upstream (token held in Zeroizing),
  but it contradicted the D-17 "gate before any mint" rule. New `http_scheme_gate` runs right after
  check_host allows, before the mint, at both sites (502 + UpstreamConnectFailed audit, host-only reason);
  connect_upstream keeps the check. TDD: the structural D-17 test now requires `http_scheme_gate(` between
  check_host and the mint in every minting dispatch fn — RED on handle_spiffe_route before the fix;
  perturbation (gate removed from handle_spiffe_assertion_credential) fails it. Unit
  `s2p_scheme_gate_before_mint` added.
- **W-2 NOT A DEFECT:** https non-default-port Host header now carries the port (RFC 9110). The commit body of
  6119ca29 already calls this out explicitly; no Host-signing code exists in the crate (SigV4 is a 501 stub).

## Info
- I-1 FIXED in 64a468d9: unreachable "no addresses to connect to" branch in connect_upstream removed.
- I-2 literal-IP fallback in http_dial_set is effectively test-only (check_host resolves literals); harmless.
- I-3 `s2p_e2e_http_ipv6_loopback_route` passes vacuously when [::1] cannot be bound (logs and returns).
- I-4 `elapsed < 2s` assertions are a proxy for "no dial"; refusal-text assertions are the stronger check.
- I-5 by design: an http://<hostname> resolving to loopback is a trusted plaintext route (document).
- I-6 route.rs load check confirmed: url crate folds IP-looking domains into Ipv4; error is host-only.

Verifier (independent, parallel): PASSED — 261014-s2p-VERIFICATION.md (against 6119ca29, before 64a468d9).
