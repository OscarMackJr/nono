---
phase: quick-261014-mrh
plan: 01
status: complete
requirements: [WR-01, IN-04]
commits: [198a81d8, 2b6e2049, 3c23efc0]
---

# Quick 261014-mrh: forwarded-path equality gate (WR-01) + harness flake (IN-04)

Fork-only change in `crates/nono-proxy`. After the url crate parses the upstream URL, the path that goes on the wire (minus the route base path) must normalize, via the matcher's own `normalize_path`, to exactly the string the endpoint policy evaluated. Any mismatch returns 403 with reason `endpoint_policy.forward_path_mismatch` and the origin is never contacted.

## What changed
- `config.rs`: `normalize_path` and `path_is_ambiguous` made `pub(crate)`. New `#[must_use] forward_path_matches_policy`. `path_is_ambiguous` now also rejects an interior empty segment combined with any `..` segment.
- `reverse.rs`: `resolve_upstream_target` is the only production caller of `parse_upstream_url`. It is used at `handle_reverse_proxy`, `handle_spiffe_route` and `handle_spiffe_assertion_credential`, before `check_host` and before any credential mint or token exchange. `deny_forward_path_mismatch` logs only the pre-transform matched path, never the wire path or upstream URL, because url_path mode embeds the credential.
- IN-04: `ghsa_8r33_drive` uses an mpsc channel (5 s wait when the origin is expected to be hit, 500 ms bounded window when blocked) instead of `sleep(150ms)`.

## Live finding
`/svc/v1/secrets//../public/x` with allow `/v1/public/**`: the matcher drops the empty segment so `..` pops a real one and it sees `/v1/public/x`. The url crate keeps it, so the wire path is `/v1/secrets/public/x`. This is fixed at the source (ambiguity rule) and by the gate.

## RED evidence (commit 198a81d8, stub gate returning true)
Saved at scratchpad `mrh-red.out`. 7 of 13 wr01_ tests failed. The key one, `wr01_e2e_interior_empty_dotdot_blocked`:
`/svc/v1/secrets//../public/x (base ''): expected 403, got "HTTP/1.1 502 Bad Gateway ..."`.
502 means the proxy forwarded and connected to the origin (the origin listener accepted), so current code allowed the bypass. Other RED failures: ambiguity unit, gate false-case units, differential, hard-coded exploits, structural (3 direct `parse_upstream_url` calls vs expected 1).

## Perturbations (all restored with `git checkout --`; `git diff --quiet -- crates/` clean)
Failing tests per perturbation (suite `wr01_` + `ghsa_8r33_`, 29-30 tests):
- P1 (remove both `#` checks in `path_is_ambiguous`): `ghsa_8r33_fragment_delimiter_is_ambiguous` (proves it applied) and `wr01_differential_gate_vs_matcher_and_url_crate`. Both `#` e2e tests (`wr01_e2e_fragment_blocked`, the `#` entry in the exploit list) still PASS, so the gate alone blocks. The differential fails by design: (a) requires the gate to be true on every non-ambiguous path, and `#` paths are gate-false.
- P5 (remove the `//`+`..` rule): `wr01_ambiguous_interior_empty_with_dotdot` and the differential (same reason as P1). `wr01_e2e_interior_empty_dotdot_blocked` and the exploit-list entry still PASS, so the gate alone blocks.
- P4 (self-canonical, empty-segment-keeping gate, plus P5 rule removed): `wr01_e2e_interior_empty_dotdot_blocked` and `ghsa_8r33_gate_denies_exploit_paths_and_never_forwards` FAIL (origin accepts), plus `wr01_ambiguous_interior_empty_with_dotdot`, `wr01_gate_rejects_divergent_wire_paths`, `wr01_differential_hard_coded_exploits_rejected`, differential. The matcher-referenced rule is what catches `//..`.
- P2 (raw `parse_upstream_url` at each site in turn, else-branch left unreachable): site 1 (`handle_reverse_proxy`): `wr01_structural_all_upstream_parses_are_gated` and `wr01_e2e_gate_alone_blocks_on_unconstrained_route`. Site 2 (`handle_spiffe_route`): structural only. Site 3 (`handle_spiffe_assertion_credential`): structural only. The SPIFFE sites have no e2e: they need a live SPIFFE source (Workload API / IdP exchange), which is infeasible here, so the structural test is the evidence.
- P3 (gate always true): `wr01_gate_rejects_divergent_wire_paths`, `wr01_gate_url_path_inject_mode_credentials`, `wr01_differential_hard_coded_exploits_rejected`, differential, `wr01_e2e_gate_alone_blocks_on_unconstrained_route`. The policy-route exploit e2e tests still pass because the source ambiguity rules overlap (defense in depth).

## Gates (Windows host)
- `cargo fmt --all -- --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: exit 0.
- `cargo test -p nono-sandbox-proxy`: lib 337 passed / 0 failed; integration 4, 6 and 0 passed; no failures. `wr01_ --list` = 14 tests (2 are `wr01_ambiguous_`); `ghsa_8r33_` 16 passed.
- No cfg-gated Unix code touched, so cross-target clippy is not required. `make` is not installed (cargo commands run directly). Task verify blocks were run as equivalent direct cargo commands rather than the literal `bash -c` scripts.

## Deviations
- Added one test not in the plan, `wr01_e2e_gate_alone_blocks_on_unconstrained_route` (commit 3c23efc0). P2 site 1 initially produced no e2e failure because the source ambiguity rules also block the policy-route exploits; an unconstrained route skips the ambiguity check, so this test isolates the gate. No gate or assertion was weakened.
- Gate and ambiguity rule landed in one commit (2b6e2049) instead of two. Task 1 RED was committed first (198a81d8), as the plan required before perturbations.
- Consequence to note: every route is gated, so a request containing `#` or `//`+`..` on a route with no endpoint constraint now gets 403 (previously forwarded truncated or altered). A url_path-mode credential containing `#` also fails closed (tested).
- Differential (a) only holds with the `#` and `//`+`..` source rules in place (see P1/P5); that is intended.

## Residual (pre-dates this task)
`//` without `..` stays allowed. The matcher collapses it, so an origin that treats `a//b` (or a trailing `/`) as a distinct resource, for example an object store, may serve a different object than the allow rule named. It cannot leave the matched prefix, because `..` combined with an interior empty segment is rejected.

## Known Stubs
None.

## Self-Check: PASSED
Commits 198a81d8, 2b6e2049, 3c23efc0 exist; working tree under `crates/` clean.
