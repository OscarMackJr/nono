---
reviewed: 2026-10-14
depth: standard
scope: 198a81d8, 2b6e2049, 3c23efc0 (crates/nono-proxy/src/config.rs, reverse.rs)
findings: {critical: 0, warning: 5, info: 5}
status: no_critical
---

# Code Review: quick task 261014-mrh (forward-path gate, WR-01 of 261014-lgu)

Reviewer output was returned inline; this is the orchestrator's record. No Critical: the reviewer could not
construct a request the policy allows whose url-crate wire path reaches a different resource while the gate
passes. Constrained routes: `path_is_ambiguous` rejects `%2e`/`%2f`/`\`/`;`/`#`/residual `%`/controls before
the gate. Unconstrained routes: the gate is the only control and is sufficient (no policy to bypass; it also
denies traversal out of the base path). Component-boundary base check correct; gate precedes `check_host`,
SPIFFE mint and token exchange at all 3 sites; parse failures never forward.

## Warnings (open — follow-up candidates)

- **WR-01 structural test is blind past the first `#[cfg(test)]`** (reverse.rs:2346 `mod capture_relay_tests`
  cuts off production code such as `transform_path_for_mode` ~3669); also foolable by `use url::Url as U`,
  `Url::options().parse`, `str::parse::<Url>`, `Url::from_str`. Better fix: compiler-enforced — move
  `parse_upstream_url` + `resolve_upstream_target` into a private submodule so the raw parser is unreachable.
- **WR-02 credential can reach logs/errors (PRE-EXISTING, not introduced here — present at 180f904b)**:
  reverse.rs:351 `debug!("Forwarding to upstream: {} {}", method, upstream_url)` logs the post-transform URL
  (url_path / query_param modes embed the real credential); reverse.rs:1424 `parse_upstream_url` error embeds
  the full `url_str`. CLAUDE.md requires redaction before logging. HIGHEST-PRIORITY follow-up.
- **WR-03 url_path mode: gate expected side is the post-transform path**, so it does not guard the transform
  itself (credential/`path_replacement` containing `/../` or `%2f` can redirect the path; operator-controlled
  input, limited severity). Fix: reject such credentials at load time in url_path mode.
- **WR-04 differential oracle still mirrors normalize_path** (same decode + empty-drop) and the corpus lacks the
  quirk atoms (`%2e`, `%2E`, `.%2e`, `%2f`, `\`, `;`, `%00`, `%FF`, `...`); escape cases skip the oracle.
- **WR-05 500 ms negative window** can hide a late wrongly-forwarded connect on loaded CI (false negative) and
  costs 500 ms per blocked case.

## Info
- IN-01 `c == '#'` decoded arm only matters for `%23` (raw `#` returns earlier) — comment it.
- IN-02 `//` without `..` allowed by design (documented residual; object-store-style origins).
- IN-03 deny log includes the pre-transform path, which carries the phantom session token in url_path mode
  (matches existing endpoint-denied logs).
- IN-04 fail-closed hard 403s: `\`/tab on unconstrained routes; a route whose base URL has a query/fragment is
  denied for every request.
- IN-05 server.rs forward/CONNECT and oauth2.rs are outside the gate (plan checker: no endpoint policy there).

Verifier (independent): passed 7/7, incl. both ambiguity rules removed together → gate alone blocks `#` and `//..` e2e.
