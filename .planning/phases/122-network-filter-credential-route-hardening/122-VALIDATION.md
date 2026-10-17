---
phase: 122
slug: network-filter-credential-route-hardening
status: validated
nyquist_compliant: true
wave_0_complete: true
created: 2026-10-16
audited: 2026-10-17
---

# Phase 122 — Validation Strategy

> Per-phase validation contract for feedback sampling during execution. Source: `122-RESEARCH.md` § Validation Architecture.
> Selector rule: every command must exit 0 **and** run ≥ 1 test. Real package names are `nono-sandbox`, `nono-sandbox-proxy` and `nono-sandbox-cli`. nono-cli has no lib target, so use `--bin nono` or `--bin nono-wfp-service`.

---

## Test Infrastructure

| Property | Value |
|----------|-------|
| **Framework** | Rust built-in harness (`cargo test`); `proptest` in nono-cli; pytest for `../nono-py` |
| **Config file** | none per crate; workspace `Cargo.toml`, `rust-toolchain.toml` |
| **Quick run command** | `cargo test -p nono-sandbox --lib net_filter` (30 tests, verified) |
| **Full suite command** | `cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used && cargo test --workspace --all-targets`. `make` is not installed on this host. |
| **Estimated runtime** | quick ~20 s; per-wave ~3-5 min; full workspace ~25+ min (the CLI sweep is slow) |

---

## Sampling Rate

- **After every task commit:** the narrowest selector in the map below for the touched crate.
- **After every plan wave:** `cargo test -p nono-sandbox --lib && cargo test -p nono-sandbox-proxy && cargo test -p nono-sandbox-cli --bin nono`, plus `cargo fmt --all -- --check`.
- **Before `/gsd-verify-work`, the phase gate:**
  - the full suite;
  - `cargo audit` (0 vulnerabilities; 5 known unmaintained warnings are acceptable per D-25);
  - both cross-target clippy gates (`cross` linux-gnu, and `cargo-zigbuild` apple-darwin with `SDKROOT` unset);
  - sequential perturbation proofs recorded in `122-PERTURBATION-EVIDENCE.md`, in the 121 format.
- **Max feedback latency:** ~300 s per wave.

---

## Per-Requirement Verification Map

Audited 2026-10-17 against the post-review-fix tree (`2ba01fc9`). Every command exited 0 and ran at least one test.

| Req | Behavior | Type | Automated Command | Tests (2026-10-17) | Status |
|-----|----------|------|-------------------|--------------------|--------|
| NETH-01 | A denied or disallowed name never reaches the resolver, in allowlist and allow-all modes | unit (async) | `cargo test -p nono-sandbox-proxy --lib filter::` | 23 passed (recording-resolver tests, 122-04; CR-01 mapped-IPv6 case) | ✅ |
| NETH-02 | Trailing-dot, punycode, control-character, IPv4-mapped and metadata variants are denied; an un-normalizable host is denied | unit + corpus | `cargo test -p nono-sandbox --lib net_filter` ; `cargo test -p nono-sandbox-proxy --lib config::` | 55 + 110 passed | ✅ |
| NETH-02 (D-07) | no_proxy validation agrees with enforcement | unit | `cargo test -p nono-sandbox-proxy --lib config::` | 110 passed (host_regression corpus) | ✅ |
| NETH-02 (D-09/D-24) | Resolution failure is denied on direct paths; the external path is name-only | unit | `cargo test -p nono-sandbox-proxy --lib` | 476 passed | ✅ |
| NETH-03 | A host:port deny wins under a wildcard allow; a bare-host deny blocks all ports; a host:port entry in an allow list is fatal | unit + CLI | `cargo test -p nono-sandbox --lib net_filter` ; `cargo test -p nono-sandbox-cli --bin nono network_policy::` ; `... --bin nono proxy_runtime::` | 55 + 55 + 51 passed (incl. built-in profile sweep) | ✅ |
| NETH-04 | An inverted or zero-end range is rejected on every platform; start == end is valid | unit | `cargo test -p nono-sandbox --lib capability::tests::test_localhost_port_range` | 6 passed | ✅ |
| NETH-04 | The WFP emitter refuses an ill-formed range and the install fails | unit (Windows) | `cargo test -p nono-sandbox-cli --bin nono-wfp-service port_range` | 8 passed (2 are structural source scans; live install is manual-only) | ✅ |
| NETH-05 #1392 | Upstream proxy + block-net errors, naming both flags | unit | `cargo test -p nono-sandbox-cli --bin nono proxy_runtime::` | 51 passed (message pinned, no double spaces after WR-04) | ✅ |
| NETH-05 #1497 | A credential-only config stays allow-all; the upstream is not auto-added (D-23 characterization) | unit | `cargo test -p nono-sandbox-cli --bin nono proxy_runtime::` | 51 passed (D-04 exception) | ✅ |
| NETH-05 #1789 | An unverified pack cannot contribute credential routes via `nono proxy --profile` | unit | `cargo test -p nono-sandbox-cli --bin nono proxy_command::` | 15 passed | ✅ |
| NETH-05 #1428 | Rate limit applies; a bad or duplicate-route config is a load error; no secret appears in reasons | unit | `cargo test -p nono-sandbox-proxy --lib rate_limit::` ; `... --lib` ; `cargo test -p nono-sandbox-cli --bin nono profile::` | 9 + 476 passed | ✅ |
| NETH-05 #1976/#1913/#1682 | Chunked decode works; the query string is kept; the audit toggle works | unit | `cargo test -p nono-sandbox-proxy --lib oauth2::` ; `... --lib audit::` | 25 + 2 passed | ✅ |
| guard | The credential-mint ordering source scan still passes | integration | `cargo test -p nono-sandbox-proxy --test spiffe_integration` | 6 passed | ✅ |
| NETH-06 | `cargo audit` is clean | tool | `cargo audit` (exit 0) | exit 0, 0 vulnerabilities | ✅ |
| NETH-07 (a) | A golden 0.8 bundle (keyed and keyless) verifies after the bump | unit + integration | `cargo test -p nono-sandbox --lib trust::` ; `cargo test -p nono-sandbox --test sigstore_golden` | 194 + 5 passed | ✅ |
| NETH-07 (b) | Sign → verify round-trips | unit | `cargo test -p nono-sandbox --lib trust::` | 194 passed | ✅ |
| NETH-07 (c) | nono-py rebuilds and its tests pass | integration | in `../nono-py`: `maturin build`, install the wheel in a venv, run pytest per file with `--basetemp` under a writable dir, excluding `test_confined_run.py` (`uv` is not installed on this host) | 163 passed / 4 Windows-platform failures / 2 skipped = pre-bump baseline (122-14); `cargo test --lib` 80 passed incl. 3 golden_vector | ✅ |
| NETH-07 | Trust-root and attestation integration tests pass | integration | `cargo test -p nono-sandbox-cli --test setup_trust_root --test offline_verify_extended_trust_bundle --test keyless_verify --test keyless_offline_invariant` | 9 (+1 ignored) + 3 + 5 + 1 passed | ✅ |
| NETH-07 | `audit_attestation` integration test | integration | `cargo test -p nono-sandbox-cli --test audit_attestation` | Host-limited: fails on Windows (`/bin/pwd` not found) identically at base 387abf07 and HEAD | manual-only (Unix host / CI) |

*Status: ⬜ pending · ✅ green · ❌ red · ⚠️ flaky*

---

## Wave 0 Requirements

- [x] Golden sigstore fixtures minted on the **0.8** stack before any sigstore edit (122-12, `crates/nono/tests/fixtures/sigstore-golden/` with `SOURCE`).
- [x] Recording-resolver tests for both modes, and a host-normalization literal-verdict corpus, RED first (122-03, 122-04).
- [x] Port-range cases for both `capability.rs` entry points, and the WFP refusal test (122-02).
- [x] D-12 fatal-error tests covering CLI flags, profiles and an embedded-policy sweep (122-05, 122-06).
- [x] Characterization tests for #1497 and #1913, documented as D-04 exceptions (122-07, 122-08).
- [x] A nono-py baseline run (`maturin build` + pytest) on the pre-bump tree (122-12).

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| WFP range refusal on a live service install | NETH-04 | Needs an admin, Windows-host service install | Optional. The unit test is the gate. |
| `audit_attestation` integration binary | NETH-07 | Needs `/bin/pwd`; fails on every Windows host (also at base) | Run `cargo test -p nono-sandbox-cli --test audit_attestation` on Linux/macOS or rely on CI. |

---

## Validation Sign-Off

- [x] All tasks have `<automated>` verify or Wave 0 dependencies
- [x] Sampling continuity: no 3 consecutive tasks without automated verify
- [x] Wave 0 covers all MISSING references
- [x] No watch-mode flags
- [x] Feedback latency < 300s (per-selector runs)
- [x] `nyquist_compliant: true` set in frontmatter

**Approval:** validated 2026-10-17 (`/gsd-validate-phase 122`)

---

## Validation Audit 2026-10-17

| Metric | Count |
|--------|-------|
| Gaps found | 0 |
| Resolved | 0 |
| Escalated (manual-only) | 1 (`audit_attestation`, host-limited, pre-existing) |

All rows re-run on the current tree; the pre-execution "❌ W0" entries were all delivered by plans 122-02..122-14 and the review fixes (122-REVIEW-FIX.md).
