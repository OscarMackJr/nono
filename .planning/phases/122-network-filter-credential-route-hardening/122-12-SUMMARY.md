---
phase: 122-network-filter-credential-route-hardening
plan: 12
subsystem: sigstore golden fixtures, pre-bump baselines
tags: [NETH-07, sigstore, golden-fixtures, baseline]
requires: ["122-11"]
provides: ["crates/nono/tests/sigstore_golden.rs", "crates/nono/tests/fixtures/sigstore-golden/*", "122-SIGSTORE-DECISION.md (Target + Baseline)"]
key-files:
  created: [crates/nono/tests/sigstore_golden.rs, crates/nono/tests/fixtures/sigstore-golden/SOURCE, crates/nono/tests/fixtures/sigstore-golden/keyed.bundle.json, crates/nono/tests/fixtures/sigstore-golden/keyed.artifact, crates/nono/tests/fixtures/sigstore-golden/keyed.spki.der, crates/nono/tests/fixtures/sigstore-golden/keyless.sigstore.json, crates/nono/tests/fixtures/sigstore-golden/keyless.artifact, crates/nono/tests/fixtures/sigstore-golden/public-good.json, crates/nono/tests/fixtures/sigstore-golden/override-vector.json, .planning/phases/122-network-filter-credential-route-hardening/122-SIGSTORE-DECISION.md]
  modified: [.planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md]
metrics:
  completed: 2026-10-17
---

# Phase 122 Plan 12: sigstore golden fixtures and pre-bump baselines Summary

Golden keyed DSSE, keyless and signed-override fixtures minted on the sigstore 0.8 stack are committed and verify green through public `nono::trust` APIs, with perturbation proof they can fail, and trust-suite plus nono-py baselines are recorded before any sigstore edit. No Cargo.toml, Cargo.lock, `crates/*/src` or `../nono-py` file changed.

## Commits

| Task | Commit |
| ---- | ------ |
| 1 keyed + override-vector fixtures, SOURCE | 2211b9be |
| 2 keyless fixtures + sigstore_golden.rs (5 tests) | 579aa785 |
| 3 baselines + perturbation rows | bf907176 |

## Gate results

- `cargo test -p nono-sandbox --test sigstore_golden`: exit 0, 5 passed.
- `cargo fmt --all -- --check`: exit 0. `cargo clippy -p nono-sandbox --test sigstore_golden -- -D warnings -D clippy::unwrap_used`: exit 0. Cross-target clippy not run: test-only change, no cfg-gated Unix code.
- Override vector verified under 0.8 in the scratch harness (`VerificationKey::from_spki` + `verify_prehashed`): PASS.
- Fixture checks: `grep -c "PRIVATE KEY"` is 0 for every file; SPKI sha256 `d1e5398f...4103a` in SOURCE equals sha256 of keyed.spki.der and of the decoded override-vector spki; override-vector.json has exactly spki_der_b64, digest_hex (64 chars), signature_b64.
- `git status --porcelain crates/` empty; `git -C ../nono-py status --porcelain` empty.

## Baselines recorded (details in 122-SIGSTORE-DECISION.md)

- `trust::` lib 194 passed; `setup_trust_root` 9 passed/1 ignored; `offline_verify_extended_trust_bundle` 3; `keyless_verify` 5; `keyless_offline_invariant` 1; `audit_attestation` 0 passed/2 failed (known `/bin/pwd` host baseline).
- nono-py: `maturin build` exit 0 (sigstore-verify 0.8.0). pytest (per file, scratch venv, `--basetemp` in scratchpad): 163 passed, 4 failed, 2 skipped. The 4 failures are Windows-platform baseline (hard-coded `/var` x2, two tests expecting a RuntimeError Windows does not raise). 4 modules are uncollectable on Windows (`sandboxed_exec` is Unix-only). `test_confined_run.py` hangs on its first live test and was excluded. Override tests: apply 15, wiring 11, live_arm 16, all passed.

## Perturbation (D-04)

Flipping a byte in keyed.bundle.json signature: 2 of 5 red. Flipping a byte in keyless.artifact: 2 of 5 red. Both restored, 5 green. Rows are in the `## NETH-07 golden fixtures` section of 122-PERTURBATION-EVIDENCE.md.

## Deviations from Plan

**1. [Rule 3 - fixture choice] Keyless trusted root.** `sigstore-verify-0.8.0/test_data/trusted_roots/public-good.json` does not verify the cosign-v3 bundle (TSA timestamp: "no certificate matches issuer and serial number"). The crate's own tests use the embedded production root, so `public-good.json` is copied from `sigstore-trust-root-0.8.0/src/trusted_root.json` instead. Recorded in SOURCE.

**2. [Evidence-driven] `verify_bundle_keyed` cannot verify a keyed bundle.** It fails closed with "v0.3 bundle must have inclusion proof" because keyed bundles carry no tlog entries. The planned positive assertion was replaced by a characterization test (`keyed_golden_bundle_rejected_by_verify_bundle_keyed_fail_closed`). Keyed verification is covered via `verify_keyed_signature`, the production path. This is the evidence plan 13 needs to decide the fate of `verify_bundle_keyed`.

**3. Override vector minting.** sigstore 0.8 has no separate prehashed-sign API. `KeyPair::sign(msg)` (ECDSA P-256 over SHA-256(msg)) with `digest_hex = SHA-256(msg)` is equivalent for `verify_prehashed`; documented in SOURCE.

**4. Host/process note.** Default `%TEMP%\pytest-of-OMack` is access-denied, hence `--basetemp`. `uv` is absent; a plain venv with the built wheel was used.

No public-API gaps: the test needed no source change.

## Decisions plan 13 needs

- `verify_bundle_keyed` has no working keyed-bundle use (see above); decide remove vs keep with this evidence. Production callers exist in nono-cli (`trust_cmd.rs`, `trust_intercept.rs`, `trust_scan.rs`) and `audit.rs`; check what bundle shapes they pass before deciding.
- The golden tests pin: keyed verify via `verify_keyed_signature`, keyless via `verify_bundle` / `verify_bundle_with_digest` with the issuer `https://github.com/login/oauth`, and the fail-closed negative controls. Any bump must keep these green without editing fixtures; if an API rename forces test edits, keep assertions identical.
- nono-py after-bump comparison set is the baseline above (including the 4 Windows failures and uncollectable modules).
- Cargo.lock shows sigstore-trust-root both 0.8.0 (transitive via verify) and 0.9.0 (direct `=0.9.0` pin plus sigstore-tuf 0.9.0); plan 13 should account for both.

## Known Stubs

None. "Acceptance bar results" and "Decision and reason" in 122-SIGSTORE-DECISION.md are intentional placeholders owned by plans 13 and 14.

## Self-Check: PASSED

Commits 2211b9be, 579aa785, bf907176 present; all fixture files, sigstore_golden.rs, 122-SIGSTORE-DECISION.md exist; `git status --porcelain crates/ Cargo.lock Cargo.toml` empty; STATE.md and ROADMAP.md untouched.
