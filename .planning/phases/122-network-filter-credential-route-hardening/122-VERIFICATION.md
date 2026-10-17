---
phase: 122-network-filter-credential-route-hardening
verified: 2026-10-17T00:00:00Z
status: passed
score: 7/7 requirements, 3/3 roadmap success criteria verified
overrides_applied: 0
gaps: []
---

# Phase 122 Verification

**Goal:** Egress decisions are made on normalized names before any DNS, port-qualified denies work, flag combinations that silently weaken the fence are rejected, dependencies are current.

## Success criteria

| # | Criterion | Status | Evidence |
|---|-----------|--------|----------|
| 1 | Trailing-dot / punycode / metadata variants denied; `lookup_host` not reached for a disallowed name | VERIFIED | `crates/nono/src/net_filter.rs` has `normalize_host`, `check_name`, `check_resolved`. `ProxyFilter::check_host_with_resolver` in `crates/nono-proxy/src/filter.rs` calls `name_gate` first and only then the resolver. The only `lookup_host` call is the default resolver closure. Tests: net_filter 50 passed. nono-sandbox-proxy lib 471 passed. |
| 2 | `host:port` deny beats wildcard allow; inverted range errors at build time and never reaches the WFP emitter | VERIFIED | `neth03_port_deny_beats_wildcard_allow_and_allow_all` test exists and passes. `capability.rs` rejects `end<start` and zero ends in two constructors. `nono-wfp-service.rs` `validate_wfp_port_range` is called before each `FWP_RANGE0` build, so the install fails instead of skipping the filter. |
| 3 | `cargo audit` clean; sigstore at 0.14 or the documented newest clean version; attestation tests and nono-py rebuild green | VERIFIED | `cargo audit` reports 0 vulnerabilities, only 5 "allowed warnings" (unmaintained crates). `audit.toml` ignore list is empty. sigstore-verify is 0.15.0 in `crates/nono/Cargo.toml`, and nono-py pins `0.15`. 0.15.0 is the first target in D-27, so it is the newest version, and the decision is recorded in `122-SIGSTORE-DECISION.md`. `sigstore_golden` ran 5 passed. nono-py bar (c) was recorded as 163 passed, equal to the baseline. I did not rerun maturin or nono-py tests. |

## Requirements

| ID | Status | Evidence |
|----|--------|----------|
| NETH-01 | SATISFIED | Name gate precedes DNS. A resolver seam is used for the recording-resolver tests (`check_host_with_resolver`). |
| NETH-02 | SATISFIED | `normalize_host` accept/reject corpus tests. `check_name_denies_every_metadata_variant_in_both_modes`. |
| NETH-03 | SATISFIED | Port-scoped deny tests. The CLI makes `host:port` allow entries and malformed entries fatal (`proxy_runtime.rs`). Orchestrator fix e4f22321 is present in the git log. |
| NETH-04 | SATISFIED | Build-time validation in `capability.rs`, plus emitter refusal in `nono-wfp-service.rs`. |
| NETH-05 | SATISFIED | Dispositions are in `122-NETH05-DISPOSITIONS.md`. Commits exist for #1392/#1789 (c908534b), #1976/#1682 (4a44bccf), and #1428 rate limiting (908ec931, adc0e815). Plans 07 to 10 each have perturbation evidence commits. |
| NETH-06 | SATISFIED | `cargo audit` has no vulnerabilities. Ignores were dropped. |
| NETH-07 | SATISFIED | See criterion 3. |

All 7 IDs are claimed by the PLANs. REQUIREMENTS.md maps no other IDs to Phase 122, so there are no orphans. The traceability table still shows "Pending", and the orchestrator owns that update.

## Spot checks run

- `cargo test -p nono-sandbox --lib net_filter`: 50 passed
- `cargo test -p nono-sandbox --test sigstore_golden`: 5 passed
- `cargo test -p nono-sandbox-proxy --lib`: 471 passed
- `cargo audit`: no vulnerabilities, 5 unmaintained warnings
- No TBD/FIXME/XXX in `net_filter.rs` or `proxy filter.rs`.

## Non-gap notes (operator follow-ups)

- ROADMAP SC3 says "sigstore at 0.14 or the documented newest clean version". 0.15.0 satisfies the second clause.
- Cargo audit still warns on unmaintained crates: async-std, fxhash, paste, rustls-pemfile, unsafe-libyaml. These are warnings, not vulnerabilities.
- Follow-ups recorded elsewhere: nono-py has 13 pre-existing advisories, TUF root expiry on 2026-11-20, verify_bundle_keyed deletion, stale CLAUDE.md MSRV text.
- I did not rerun the cross-target (Linux/macOS) clippy gates or the full `--bin nono` suite.
- The WFP emitter refusal was verified by reading the code only. It is Windows-only and I did not exercise it live.

## Gaps

None.
