---
reviewed: 2026-10-14
depth: standard
scope: 091c2652, e62eaecd, f38bbb81 (crates/nono-proxy/src/config.rs, reverse.rs, crates/nono-cli/src/query_ext.rs)
findings: {critical: 1, warning: 2, info: 4}
status: critical_fixed
---

# Code Review: quick task 261014-lgu (GHSA-8r33 port)

Reviewer output was returned inline; this file is the orchestrator's record of it and its dispositions.

## Critical

### CR-01: `#` fragment makes the matched path differ from the forwarded path — FIXED in 75f64beb
- `path_is_ambiguous` stripped only `?`; the matcher resolved dot-segments across `#`, while
  `parse_upstream_url` (`url::Url::parse`) truncates the path at `#`.
- Exploit: allow `/v1/public/**`, deny `/v1/secrets/**`; `GET /svc/v1/secrets#/../public/x` matched as
  `/v1/public/x` (allowed) and reached the origin as `/v1/secrets` with the injected credential.
- Red evidence (orchestrator, before fix): `ghsa_8r33_fragment_delimiter_is_ambiguous` FAILED and
  `ghsa_8r33_gate_denies_exploit_paths_and_never_forwards` FAILED (exploit reached the local origin) —
  `FAILED. 14 passed; 2 failed`.
- Fix: reject a raw `#` anywhere in the target (before the query split) and a once-decoded `#`.
- Green: proxy lib 323 passed / 0 failed; `ghsa_8r33_` 16 passed. clippy `-D warnings -D clippy::unwrap_used`
  and `fmt --check` clean.
- Perturbation: disabling the raw-`#` check fails `ghsa_8r33_fragment_delimiter_is_ambiguous`; the e2e test
  still passes because the decoded-char check independently catches a raw `#` (two layers).
- Upstream note: v0.80.0's `path_is_ambiguous`, `parse_request_line` and URL construction are the same shape
  (code-read, not executed). Disclosure to upstream is an OPERATOR DECISION — private channel only.

## Warnings (open, routed as follow-ups)

### WR-01: matcher and forwarder normalization are not tied by construction
CR-01 is an instance of a CLASS: a hand-rolled matcher normalizer vs `url::Url` in the forwarder. Class-level
fix: at each forwarding site (`reverse.rs` ~328-353, ~628-634, ~947-954), deny when the url-crate-parsed path
differs from the route base path + the matched normalized path. Not done here — proposed follow-up.

### WR-02: `;` is rejected in every path position
Fail-closed and identical to upstream 61cd22bf, but over-rejects matrix-param APIs (`/a;b`). Accepted for
upstream parity; document in route-config docs or narrow to dot-segment-adjacent `;` later.

## Info
- IN-01: above-root escape detection is pinned (also confirmed by the verifier's perturbation). Added
  `/v1/../..` (pop-to-empty then escape) to the unit list in 75f64beb.
- IN-02: `literal_separator(true)` at all 3 GlobBuilder sites + query_ext; encoded variants rejected; no
  unwrap/expect outside tests; no panics on attacker input; `allows_all_without_l7` exemption sound.
- IN-03: `query_ext.rs` (diagnostic only) has no ambiguity check, so `nono why`-style display can call
  `/v1/public/..;x/secrets` allowed while the proxy denies it. UX mismatch, not an access hole.
- IN-04: `ghsa_8r33_gate_clean_path_reaches_origin` asserts acceptance after a 150 ms settle — possible
  flake under load; switch to a channel signal.
