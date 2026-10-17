# Phase 122 sigstore bump decision record (NETH-07)

Started by plan 12; acceptance results filled by plans 13 and 14.

## Target

Per D-27: try 0.15.0 first, then 0.14.0, then older, stopping at the first version that meets the acceptance bar. Current pin: sigstore-verify/sign 0.8.0 (sigstore-trust-root 0.8.0 transitive, plus a direct `=0.9.0` pin).

### API-diff notes (read from sigstore-verify/-sign/-crypto/-types/-trust-root 0.15.0 sources and the 0.9 -> 0.15 CHANGELOG before any code change)

| 0.8 symbol (nono usage) | 0.15 equivalent | Where | Semantics |
|---|---|---|---|
| `verify_with_key(bytes, bundle, key, root)` | `verify(bytes, bundle, &PublicKeyVerificationPolicy::new(key), root)` | `trust/bundle.rs` `verify_bundle_keyed` | policy verifies tlog by default; NOT skipped (see Decisions) |
| `VerificationPolicy::default()` | `VerificationPolicy::any_identity()` (cert chain, SCT, tlog all on; no `Default`) | `bundle.rs` tests, `package_cmd.rs`, `profile_runtime.rs`, `trust_intercept.rs`, `trust_scan.rs`, 2 test files | identical checks |
| `VerificationPolicy::with_issuer(i)` | `any_identity().require_issuer(i)` | `trust_cmd.rs` (x2) | identical; identity still unset |
| `policy.verify_sct` (pub field) | `policy.certificate()` -> `CertificatePolicy::Verify { verify_sct, .. }` + `verifies_tlog()` | `bundle.rs` test `verification_policy_default_enables_sct_verification` | assertion kept (SCT on) and extended (tlog on) |
| `VerificationKey::from_spki(&k, scheme)` | `from_spki_with_scheme(&k, scheme)` (`from_spki(&k)` now auto-detects) | `bundle.rs`, `signing.rs` tests | explicit P-256 scheme pin kept (stricter than auto-detect) |
| `VerificationMaterialContent::PublicKey { hint }` | `PublicKey(PublicKeyIdentifier)`; enum `#[non_exhaustive]` | `bundle.rs` `extract_signer_identity`, `signing.rs` | wildcard arm returns a `TrustVerification` error (fail closed) |
| `Bundle { .. }` / `VerificationMaterial { .. }` literals | `Bundle::new(MediaType, VerificationMaterial::new(content), SignatureContent)` (all `#[non_exhaustive]`) | `signing.rs` (x2) | same wire output |
| `bundle.media_type: String` | `MediaType` enum (`as_str()`) | `signing.rs` tests | assertions compare `as_str()` |
| `DsseEnvelope::new(.., Vec<DsseSignature>)`, `DsseSignature { sig, keyid }` | `DsseEnvelope::new(.., DsseSignature)` single signature; `DsseSignature::new(sig, keyid)` | `signing.rs` (x2) | fork mints single-signature envelopes only; multi-signature third-party envelopes now fail to parse |
| `parse_certificate_info(&[u8])` | `parse_certificate_info(&DerCertificate)` | `bundle.rs` | public `parse_cert_info(&[u8])` signature unchanged (wraps) |
| `TlogKey.valid_for.end: String` | `jiff::Timestamp` | `check_trusted_root_freshness` | day-granular UTC compare kept via `Timestamp` Display; WR-05 shape guard kept |
| `KeyPair::EcdsaP256(kp)` (pub variant) | opaque `KeyPair::from_pkcs8_der(..)` / `generate_ecdsa_p256()` | `trust_cmd.rs reconstruct_key_pair` | aws-lc-rs PKCS#8 P-256 parse retained as a fail-closed pre-check |
| `sigstore_trust_root::{DEFAULT_TUF_URL, PRODUCTION_TUF_ROOT}` | `SigstoreInstance::PublicGood.tuf_url()` / `.tuf_root()` | `trust_refresh.rs` | `TRUSTED_ROOT_TARGET` unchanged |
| `SigningContext::production()` (sync), `SigningConfig`, `with_config` | `SigningContext::production().await?` (fetches signing config via TUF); `SigningServices::new(fulcio, rekor)` + `SigningContext::new` | `trust_cmd.rs`, `tools/sign-fixture` | test-only override keeps ECDSA P-256 / Rekor v1 / no TSA defaults |
| `get_identity_token()` | `sigstore_oidc::authenticate(oidc_url)` with the signing-config OIDC URL | `tools/sign-fixture` | interactive fallback only |
| `LogEntry.integrated_time: i64`, `kind_version.kind/.version` fields | `Option<jiff::Timestamp>`, `kind()` / `version()` methods | `tools/sign-fixture` printing | display only |

Crate MSRV: sigstore-verify/-sign 0.15.0 declare `rust-version = "1.86"`. The workspace `rust-version` is already `1.95` (`rust-toolchain.toml` pins 1.98.1), so there is no MSRV bump. CLAUDE.md still says "Rust 1.82"; that text is stale and was not changed here.

## Baseline (pre-bump)

Taken 2026-10-17 on the unchanged tree (no Cargo.toml, Cargo.lock, crates/*/src or ../nono-py edits by plan 12). Host: Windows 11.

| Command | Exit | Tests |
|---|---|---|
| `cargo test -p nono-sandbox --lib trust::` | 0 | 194 passed |
| `cargo test -p nono-sandbox --test sigstore_golden` | 0 | 5 passed (new, plan 12) |
| `cargo test -p nono-sandbox-cli --test setup_trust_root` | 0 | 9 passed, 1 ignored |
| `cargo test -p nono-sandbox-cli --test offline_verify_extended_trust_bundle` | 0 | 3 passed |
| `cargo test -p nono-sandbox-cli --test keyless_verify` | 0 | 5 passed |
| `cargo test -p nono-sandbox-cli --test keyless_offline_invariant` | 0 | 1 passed |
| `cargo test -p nono-sandbox-cli --test audit_attestation` | 101 | 0 passed, 2 FAILED (known host baseline: `/bin/pwd` missing; also failing at phase base 387abf07) |

Golden fixtures: `crates/nono/tests/fixtures/sigstore-golden/` (keyed DSSE bundle + SPKI, cosign v3 keyless bundle + production trusted root, override raw-signature vector; provenance in SOURCE). Observation recorded for plan 13: `verify_bundle_keyed` rejects the keyed golden bundle fail-closed ("v0.3 bundle must have inclusion proof": keyed bundles carry no tlog entries); keyed bundles are verified through `verify_keyed_signature`. This is pinned by `keyed_golden_bundle_rejected_by_verify_bundle_keyed_fail_closed`.

### nono-py baseline (../nono-py, branch 44-broker-ffi-lockstep, after plans 08/09 fixed the ProxyConfig literal)

- `maturin build --out <scratch>`: exit 0 (debug profile, wheel `nono_sandbox-0.70.0-cp312-cp312-win_amd64.whl`, compiled against sigstore-verify 0.8.0). Incidental Cargo.lock rewrite reverted; `git -C ../nono-py status --porcelain` is empty.
- pytest (venv in scratchpad, wheel installed; `uv` is not installed on this host). Needed `--basetemp` in the scratchpad because the default `%TEMP%\pytest-of-OMack` dir is access-denied here. Run per file with a timeout:
  - 163 passed, 4 failed, 2 skipped across 12 modules, including `test_override_apply.py` 15 passed, `test_override_wiring.py` 11 passed, `test_live_arm.py` 16 passed.
  - 4 failed, all Windows-platform baseline, not sigstore-related: `test_capability_set.py::...test_multiple_paths` and `test_query.py::...test_context_reflects_caps_at_creation_time` (hard-coded `/var` path), `test_policy.py::...test_validate_deny_overlaps_matches_platform_behavior` and `test_broker_ffi_mapping.py::...test_sandbox_init_error_maps_to_runtime_error` (expect a RuntimeError that Windows does not raise).
  - Not collectable on Windows: `test_integration_exec.py`, `test_proxy_only.py`, `test_sandboxed_exec.py`, `test_smoke.py` (import `sandboxed_exec`, which is Unix-only).
  - `test_confined_run.py` hangs on its first live test under git-bash (timeout 90 s), consistent with the known live-run hang; excluded from the baseline.
  - Compare after-bump runs against exactly this set; any new failure is attributable to the bump.

## Acceptance bar results

### Attempt 1: sigstore 0.15.0 (plan 13, commit c5b4e56e) - PASSED, no fallback needed

Host: Windows 11, rustc 1.98.1.

| Command | Exit | Tests | Baseline |
|---|---|---|---|
| (a) `cargo test -p nono-sandbox --test sigstore_golden` (0.8-minted keyed + keyless fixtures, fixture files UNCHANGED) | 0 | 5 passed | 5 |
| (b) `cargo test -p nono-sandbox --lib trust::` (includes `trust::signing` sign-then-verify round trips) | 0 | 194 passed | 194 |
| `cargo test -p nono-sandbox-cli --test setup_trust_root` | 0 | 9 passed, 1 ignored | 9 + 1 ignored |
| `cargo test -p nono-sandbox-cli --test offline_verify_extended_trust_bundle` | 0 | 3 passed | 3 |
| `cargo test -p nono-sandbox-cli --test keyless_verify` | 0 | 5 passed | 5 |
| `cargo test -p nono-sandbox-cli --test keyless_offline_invariant` | 0 | 1 passed | 1 |
| `cargo test -p nono-sandbox-cli --test audit_attestation` | 101 | 0 passed, 2 failed (`/bin/pwd: cannot find binary path`) | identical host baseline |
| `cargo test -p nono-sandbox-cli --bin nono trust` | 0 | 106 passed | n/a |
| `cargo build --workspace --all-targets` (also `-p nono-sandbox-cli --all-targets --features test-trust-overrides`) | 0 | n/a | n/a |
| `cargo build -p sign-fixture` | 0 | n/a | n/a |
| `cargo fmt --all -- --check` | 0 | n/a | n/a |
| `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` | 0 | n/a | n/a |
| `cargo audit` | 0 | 5 unmaintained warnings (async-std, fxhash, paste, rustls-pemfile, unsafe-libyaml); no vulnerability; none sigstore-related | n/a |
| `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` | 0 | n/a | n/a |
| `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset) | 0 | n/a | n/a |

Bars (a) and (b) of D-20 are met on 0.15.0. Bar (c) (nono-py) is plan 14. The `audit_attestation` failures are the pre-existing `/bin/pwd` host baseline.

### Bar (c): nono-py on sigstore 0.15.0 (plan 14, nono-py commit 88978df) - PASSED

nono-py migrated by compiler error, edits limited to the D-02 deltas in `src/override.rs` (`VerificationKey::from_spki` -> `from_spki_with_scheme`, `verify_prehashed(&Sha256Hash)` -> `verify_prehashed(&[u8])`, unused `Sha256Hash` import dropped) and `Cargo.toml` (`sigstore-verify` "0.8" -> "0.15"); `Cargo.lock` re-resolved with `cargo update -p sigstore-verify --precise 0.15.0`. No other nono-py source changed. `sigstore-verify` default features retained; `skip_*` not used.

| Command | Exit | Result | Baseline (plan 12) |
|---|---|---|---|
| `cargo build` (nono-py) | 0 | ok | n/a |
| `maturin build --out <scratch>` | 0 | wheel `nono_sandbox-0.70.0-cp312-cp312-win_amd64.whl` | exit 0 |
| `cargo test --lib` (nono-py) | 0 | 80 passed (incl. 3 new `golden_vector` tests) | n/a |
| `cargo test --lib golden_vector` | 0 | 3 passed: vector verifies through production `verify_ecdsa_digest`; flipped signature byte -> BadSignature; flipped digest byte -> BadSignature | new |
| pytest per file in scratch venv with the new wheel, `--basetemp` in scratchpad, `test_confined_run.py` excluded (hangs) | per-file | 163 passed, 4 failed, 2 skipped; `test_override_apply` 15, `test_override_wiring` 11, `test_live_arm` 16; same 4 uncollectable modules | 163 / 4 / 2; 15 / 11 / 16; same 4 uncollectable |

The 4 failures are exactly the plan-12 Windows-platform baseline set (`test_multiple_paths`, `test_context_reflects_caps_at_creation_time`, `test_validate_deny_overlaps_matches_platform_behavior`, `test_sandbox_init_error_maps_to_runtime_error`); no new failure. The uncollectable modules are the same four (`test_integration_exec`, `test_proxy_only`, `test_sandboxed_exec`, `test_smoke`).

Golden vector placement: `verify_ecdsa_digest` is `pub(crate)` with no Python-visible wrapper, so (per the plan's fallback) the 0.8-minted vector `tests/fixtures/override-vector.json` (byte-identical copy of the core fixture) is exercised by a `#[cfg(test)] mod golden_vector` in `src/override.rs` instead of a Python test file. Perturbation proof: making `verify_ecdsa_digest` ignore the verify result turns both negative tests red (2 red of 3); restored.

`cargo audit` on nono-py: 13 vulnerability advisories (pyo3 x2, quinn-proto x5, rustls x4, h2, crossbeam-epoch), IDENTICAL set before (HEAD~1 lock) and after the bump; none sigstore-related and none introduced by this plan. This lock was never audited by earlier plans and is not covered by the "cargo audit 0" gate on the main workspace; flagged for the operator.

### Test-code edits forced by the bump (assertions semantically identical)

- `crates/nono/tests/sigstore_golden.rs`: two call sites `VerificationPolicy::default()` -> `VerificationPolicy::any_identity()` (the type has no `Default` in 0.15). No fixture byte and no assertion changed (`git diff c5b4e56e~1 -- crates/nono/tests/fixtures/sigstore-golden` is empty).
- `crates/nono/src/trust/signing.rs` tests: `from_spki` -> `from_spki_with_scheme`; `media_type` compared via `.as_str()`.
- `crates/nono/src/trust/bundle.rs` tests: `extract_identity_from_cert` takes `&DerCertificate`; the SCT-default test now asserts `CertificatePolicy::Verify { verify_sct: true, .. }` plus `verifies_tlog()`.
- `crates/nono-cli/tests/keyless_offline_invariant.rs`: `default()` -> `any_identity()`.
- `crates/nono-cli/tests/fixtures/tuf/trusted_root_baseline.json` regenerated (NOT a golden fixture): sigstore-types 0.15 omits `"end": null` in `validFor`, so the serialized trusted-root cache differs by exactly those five null fields (verified by diff). The file is the exact output of the same `TrustedRoot::from_json` + `to_string_pretty` that `scripts/regenerate-tuf-test-fixtures.sh` uses (that script's `sigstore-verify` pin was bumped 0.7.0 -> 0.15.0). The 0.15 reader round-trips the cache (`cache_file_loadable_by_load_production_trusted_root` green). A cache written by 0.15 omits null `end`; whether an old nono binary reads that cache was not exercised.

### Embedded TUF root (T-122-13-04)

The embedded public-good TUF anchor changed: sigstore-trust-root 0.8.0 `repository/tuf_root.json` is root v14 (expires 2026-06-22T13:27:01Z); 0.15.0 ships root v15 (expires 2026-11-20T13:58:18Z), byte-identical to the 0.9.0 crate's file. Same 6 key ids, same thresholds (root 3, targets 3, snapshot 1, timestamp 1), 5 signatures. This is the normal public-good rotation, not an anchor swap. `setup_trust_root` (9 passed) is green. NOTE: v15 expires 2026-11-20, about five weeks after 2026-10-17, so a later sigstore-trust-root release (or the live TUF chain walk, which needs network) is needed before then. The ignored live network test was not run.

### Decisions recorded by plan 13

1. `verify_bundle_keyed`: KEPT, with the 0.15 default tlog verification (no `skip_tlog_unsafe()`). It has no production caller (grep: definition, `trust/mod.rs` re-export and `sigstore_golden.rs` only), but deleting it would force removing the golden characterization test that pins its fail-closed behavior, and the bump must not edit golden assertions. Behavior is identical to 0.8: a keyed bundle without tlog entries is rejected ("inclusion proof"). Production keyed verification goes through `verify_keyed_signature` (bundles minted by `sign_bytes`: public-key material, no tlog). FOLLOW-UP FOR THE OPERATOR (not done here): delete `verify_bundle_keyed`, its `trust/mod.rs` export and the characterization test if no embedder needs it.
2. `VerificationPolicy::default()` -> `any_identity()` everywhere; `with_issuer(i)` -> `any_identity().require_issuer(i)`. No `skip_*` call exists in `crates/` or `tools/` (the only grep hit is an explanatory comment).
3. Behavior change: third-party multi-signature DSSE envelopes no longer parse (single-signature type).
4. Behavior change: `SigningContext::production()` fetches the signing config over TUF (network) at `nono trust sign --keyless` time.
5. Trust-root accounting: Cargo.lock no longer contains sigstore-trust-root 0.8.0 or 0.9.0; a single 0.15.0 comes through sigstore-verify, sigstore-sign and the nono-cli direct dependency. The `=0.9.0` side pin is deleted.
6. Windows build finding (not fixed): `sigstore-crypto/aws-lc-rs` makes `aws-lc-sys` a normal dependency of `nono-sandbox`. On Windows x86_64 a bare `cargo build -p nono-sandbox` (or `-p nono-ffi`) without NASM on PATH fails in the `aws-lc-sys` build script ("NASM command not found"), because the `prebuilt-nasm` feature is only unified in when rustls is in the graph (workspace builds, `--tests`/dev-deps and `nono-sandbox-cli` are fine; `cargo build --workspace --all-targets` passed). The operator may want `aws-lc-rs = { version = "1", features = ["prebuilt-nasm"] }` for the core crate on Windows, or documented NASM.

## New crate names for the human lockfile review (plan 14)

Computed by parsing `Cargo.lock` as TOML at HEAD~1 and HEAD. All from the crates.io registry.

| Crate | Version | Status | Pulled in by |
|---|---|---|---|
| glob | 0.3.4 | the ONLY crate name not previously in the lock | sigstore-tuf 0.15.0 |
| base64 | 0.23.1 | new version of an existing name (0.22.1 remains) | sigstore-types/-crypto 0.15, reqwest, httpmock, hyper-util |
| pem | 4.0.0 | new version of an existing name | sigstore-types 0.15.0, rcgen, tough |
| serde_json_canonicalizer | 0.4.1 | new version (replaces 0.3.2) | sigstore-verify 0.15.0 |
| sigstore-bundle, -crypto, -fulcio, -merkle, -oidc, -rekor, -sign, -trust-root, -tsa, -tuf, -types, -verify | 0.15.0 each | replace 0.8.0 / 0.9.0 | nono-sandbox (verify), nono-sandbox-cli (sign, trust-root), sign-fixture |

Removed from the lock: cmpv2 0.2.0, crmf 0.2.0, reqwest 0.12.28, sha1 0.10.6, signature 2.2.0, wasm-streams 0.4.2, x509-tsp 0.1.0, serde_json_canonicalizer 0.3.2, and every sigstore-* 0.8.0/0.9.0 entry. None of the names seen in the research trial (borsh, defmt, jiff-core, zlib-rs, core_detect, toml_edit, pkg-config, rand_pcg, proc-macro-crate, jsonschema-regex) are additions in this resolution.


## Lockfile review

Computed by parsing each `Cargo.lock` as TOML before and after (script in session scratch). All sources are the crates.io registry. Registry metadata fetched from the crates.io API on 2026-10-17.

### nono main repo (`Cargo.lock`, plan 13 commit c5b4e56e vs its parent)

Added crate NAMES (only one):

| Crate | Version | Pulled in by | Created | Downloads | Repository |
|---|---|---|---|---|---|
| glob | 0.3.4 | sigstore-tuf 0.15.0 | 2014-11-11 | 662,928,606 | https://github.com/rust-lang/glob (rust-lang org) |

New versions of existing names: base64 0.23.1 (0.22.1 remains), pem 4.0.0, serde_json_canonicalizer 0.4.1, sigstore-bundle/-crypto/-fulcio/-merkle/-oidc/-rekor/-sign/-trust-root/-tsa/-tuf/-types/-verify 0.15.0.

Removed crate names: cmpv2 0.2.0, crmf 0.2.0, sha1 0.10.6, signature 2.2.0, wasm-streams 0.4.2, x509-tsp 0.1.0 (plus old versions reqwest 0.12.28, serde_json_canonicalizer 0.3.2 and all sigstore-* 0.8/0.9).

### nono-py (`../nono-py/Cargo.lock`, plan 14 commit 88978df vs its parent)

Added crate NAMES (two):

| Crate | Version | Pulled in by | Source | Created | Downloads | Repository |
|---|---|---|---|---|---|---|
| glob | 0.3.4 | sigstore-tuf 0.15.0 | crates.io | 2014-11-11 | 662,928,606 | https://github.com/rust-lang/glob |
| linux-keyutils | 0.2.5 | keyring 3.6.3 (via nono core) | crates.io | 2022-09-24 | 16,137,900 | https://github.com/landhb/linux-keyutils |

`linux-keyutils` is NOT a sigstore effect: nono-py's lock predated core commit d33e1f44 (`move the Linux keyring to linux-native so binaries stop linking libdbus`), so re-resolving the path dependency picked up the keyring feature change. It is the matching removal of dbus 0.9.11, dbus-secret-service 4.1.0, libdbus-sys 0.2.7 (and parking_lot/lock_api/scopeguard/redox_syscall transitives, futures-executor/-macro, async-recursion).

New versions of existing names: aws-lc-rs 1.17.0 -> 1.18.2, aws-lc-sys 0.41.0 -> 0.46.0, base64 0.23.1 added, pem 3.0.6 -> 4.0.0, serde_json_canonicalizer 0.3.2 -> 0.4.1, sigstore-* -> 0.15.0 (the two-version 0.8/0.9 split collapses to one), reqwest 0.12.28 and rand_core 0.6.4 dropped.

Removed crate names: async-recursion, cmpv2, crmf, dbus, dbus-secret-service, futures-executor, futures-macro, libdbus-sys, lock_api, olpc-cjson, parking_lot, parking_lot_core, redox_syscall, scopeguard, serde_plain, sha1, signature, snafu, snafu-derive, tough, typed-path, unicode-normalization, wasm-streams, x509-tsp.

### Advisory status

- Main workspace: `cargo audit` exit 0, 0 vulnerabilities, 5 unmaintained warnings (none sigstore).
- nono-py: 13 vulnerability advisories, identical before and after the bump (see bar (c)); not a regression, but a standing exposure in the binding's lock.

## Decision and reason

**Chosen: sigstore 0.15.0** (D-27 first choice; no fallback attempted, no step-down needed).

Acceptance bars (D-20):
- (a) 0.8-minted golden fixtures verify unchanged on 0.15.0: `sigstore_golden` 5 passed (baseline 5), fixture bytes untouched.
- (b) sign-then-verify round trips: `trust::` lib 194 passed (baseline 194); CLI trust binaries match baseline (`setup_trust_root` 9+1 ignored, `offline_verify_extended_trust_bundle` 3, `keyless_verify` 5, `keyless_offline_invariant` 1; `audit_attestation` 2 failed on `/bin/pwd`, identical host baseline).
- (c) nono-py: `maturin build` exit 0; pytest 163 passed / 4 failed / 2 skipped, identical to the plan-12 baseline (override apply 15, wiring 11, live_arm 16); 3 new golden-vector Rust tests pass.

Reason: 0.15.0 is the newest release, meets all three bars with no weakening of verification (`any_identity()` keeps cert chain, SCT and tlog on; no `skip_*` anywhere), and collapses the 0.8/0.9 trust-root split into one version. Lockfile new crate names reviewed and approved by the operator on 2026-10-17: glob 0.3.4 (approved by operator 2026-10-17) and linux-keyutils 0.2.5 (approved by operator 2026-10-17). Final `cargo audit` on the main workspace: exit 0, no vulnerabilities, 5 unmaintained warnings (none sigstore). Fallback attempts: none.

Dispositions and user-visible changes:
- `verify_bundle_keyed`: kept fail-closed (default tlog verification, no `skip_tlog_unsafe`). It has no production caller; deleting it with its characterization test is an OPERATOR FOLLOW-UP.
- Embedded TUF root changed: v14 (expired 2026-06-22) -> v15, same keys and thresholds. v15 expires 2026-11-20, so a trust-root refresh is needed before then (OPERATOR FOLLOW-UP).
- Keyless signing (`SigningContext::production()`) is now async and fetches the signing config over TUF, so it needs network access.
- Multi-signature DSSE envelopes from third parties no longer parse (single-signature type). Verification strength is unchanged.
- Windows: `aws-lc-sys` is now a normal dependency of the core crate; a bare `cargo build -p nono-sandbox` / `-p nono-ffi` fails without NASM (workspace and CLI builds are fine). Consider `prebuilt-nasm` on the core crate (OPERATOR FOLLOW-UP).
- Whether an older nono binary can read a trusted-root cache written by 0.15 (null `validFor.end` omitted) is untested.
- MSRV: sigstore 0.15 needs 1.86; the workspace `rust-version` is already 1.95, so no change. CLAUDE.md still says 1.82 (stale; OPERATOR FOLLOW-UP).
- Suite gap: the fail-closed wildcard arm on the `#[non_exhaustive]` material enum cannot be driven red by any test (evidence row 6).
- OPERATOR FOLLOW-UP (nono-py audit): `cargo audit` on `../nono-py` reports 13 vulnerability advisories (pyo3 x2, quinn-proto x5, rustls x4, h2, crossbeam-epoch), identical before and after this bump; none come from sigstore. Not fixed here (out of D-02 scope); that lock is not covered by the main-repo audit gate.
