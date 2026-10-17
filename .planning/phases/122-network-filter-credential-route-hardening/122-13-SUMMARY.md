---
phase: 122-network-filter-credential-route-hardening
plan: 13
subsystem: sigstore trust stack bump
tags: [NETH-07, sigstore, 0.15.0, supply-chain]
requires: ["122-12"]
provides: ["sigstore 0.15.0 across core, cli, sign-fixture", "122-SIGSTORE-DECISION.md bar (a)/(b) results"]
key-files:
  modified: [Cargo.lock, crates/nono/Cargo.toml, crates/nono-cli/Cargo.toml, tools/sign-fixture/Cargo.toml, tools/sign-fixture/src/main.rs, crates/nono/src/trust/bundle.rs, crates/nono/src/trust/signing.rs, crates/nono-cli/src/trust_cmd.rs, crates/nono-cli/src/trust_refresh.rs, crates/nono-cli/src/trust_scan.rs, crates/nono-cli/src/trust_intercept.rs, crates/nono-cli/src/package_cmd.rs, crates/nono-cli/src/profile_runtime.rs, .planning/phases/122-network-filter-credential-route-hardening/122-SIGSTORE-DECISION.md, .planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md]
metrics:
  completed: 2026-10-17
---

# Phase 122 Plan 13: sigstore 0.8 to 0.15.0 Summary

Workspace moved to sigstore 0.15.0 (first choice; no fallback needed). The 0.8-minted golden bundles verify unchanged, sign-then-verify round-trips pass, and verification strength is unchanged (`any_identity()` keeps cert chain, SCT and tlog on; no `skip_*` introduced).

## Commits

| Task | Commit |
|---|---|
| 1+2 atomic bump (core trust modules, CLI, sign-fixture, manifests, lock) | c5b4e56e |
| 3 acceptance results, perturbation rows | 7aa9c1ba |

## Gate results (all vs plan 12 baselines; full table in 122-SIGSTORE-DECISION.md)

- `sigstore_golden` 5 passed (baseline 5); `trust::` lib 194 passed (194); `setup_trust_root` 9 passed + 1 ignored; `offline_verify_extended_trust_bundle` 3; `keyless_verify` 5; `keyless_offline_invariant` 1; `--bin nono trust` 106 passed; `audit_attestation` 0 passed / 2 failed (`/bin/pwd` host baseline, identical).
- `cargo build --workspace --all-targets` 0 (also with `--features test-trust-overrides`); `cargo fmt --check` 0; workspace clippy `-D warnings -D clippy::unwrap_used` 0; `cargo audit` 0 (5 unmaintained warnings, none sigstore); `cross clippy` linux-gnu 0; `cargo-zigbuild clippy` apple-darwin 0 (SDKROOT unset).

## Deviations from Plan

1. **[Rule 3] Golden test file touched (rename only).** `VerificationPolicy::default()` does not exist in 0.15; two call sites in `crates/nono/tests/sigstore_golden.rs` became `any_identity()`. No assertion and no fixture byte changed.
2. **[Rule 1] `verify_bundle_keyed` kept, not deleted.** The plan preferred deletion; that would have required deleting the golden characterization test that pins its fail-closed behavior, contradicting the no-golden-edit rule and the handoff instruction to keep semantics. Kept with default tlog verification (no `skip_tlog_unsafe`); identical fail-closed result ("inclusion proof"). Deletion recorded as an operator follow-up.
3. **[Rule 1] TUF baseline fixture regenerated.** `crates/nono-cli/tests/fixtures/tuf/trusted_root_baseline.json` differed only by five `"end": null` lines (0.15 omits null `validFor.end`). Replaced with the exact new serialization (same code the regen script runs); script's sigstore-verify pin bumped to 0.15.0. Not a golden fixture.
4. **[Rule 1] fail-closed arm perturbation (plan Task 3) cannot go red.** The wildcard arm on the `#[non_exhaustive]` `VerificationMaterialContent` is unreachable from outside sigstore-types; no test can construct an unknown variant. Recorded as a suite gap in 122-PERTURBATION-EVIDENCE.md (row 6). Two other rows proved useful: `.skip_tlog_unsafe()` on `verify_bundle_keyed` turns the golden fail-closed test red; both byte-flips turn the positive golden tests red (1 red each, plan 12 recorded 2).
5. **Stale CLAUDE.md MSRV.** CLAUDE.md says Rust 1.82; workspace `rust-version` is already 1.95. sigstore 0.15 needs 1.86, so no MSRV change. CLAUDE.md not edited.

## New crates for plan 14 lockfile review

Only one genuinely new name: `glob 0.3.4` (via sigstore-tuf 0.15.0, crates.io). New versions of existing names: `base64 0.23.1`, `pem 4.0.0`, `serde_json_canonicalizer 0.4.1`, and all `sigstore-*` 0.15.0 (bundle, crypto, fulcio, merkle, oidc, rekor, sign, trust-root, tsa, tuf, types, verify). Removed: cmpv2, crmf, reqwest 0.12.28, sha1 0.10.6, signature 2.2.0, wasm-streams, x509-tsp, and all sigstore 0.8/0.9 entries. Details in the decision file.

## Decisions / findings plan 14 and the operator need

- Embedded TUF anchor rotated v14 (expired 2026-06-22) to v15, same keys and thresholds; v15 itself expires 2026-11-20.
- `SigningContext::production()` now needs network (TUF) at keyless-sign time; multi-signature DSSE envelopes no longer parse.
- Windows: bare `cargo build -p nono-sandbox` / `-p nono-ffi` now fails without NASM (aws-lc-sys, `prebuilt-nasm` only unified in through rustls); workspace and CLI builds are fine. Consider enabling `prebuilt-nasm` on the core crate for Windows.
- Operator follow-up: delete `verify_bundle_keyed` (no production caller) with its golden characterization test.
- nono-py (bar c) and its comparison set are untouched; `../nono-py` not edited.

## Known Stubs

None.

## Self-Check: PASSED

Commits c5b4e56e and 7aa9c1ba present; `git status --porcelain crates/` empty; golden fixtures untouched; STATE.md and ROADMAP.md not modified.
