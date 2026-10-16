---
phase: 122
slug: network-filter-credential-route-hardening
status: draft
nyquist_compliant: false
wave_0_complete: false
created: 2026-10-16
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

| Req | Behavior | Type | Automated Command | File Exists | Status |
|-----|----------|------|-------------------|-------------|--------|
| NETH-01 | A denied or disallowed name never reaches the resolver, in allowlist and allow-all modes | unit (async) | `cargo test -p nono-sandbox-proxy --lib filter::` | ❌ W0 recording-resolver tests | ⬜ |
| NETH-02 | Trailing-dot, punycode, control-character and metadata variants are denied; an un-normalizable host is denied | unit + corpus | `cargo test -p nono-sandbox --lib net_filter` ; `cargo test -p nono-sandbox-proxy --lib config::` | ❌ W0 normalization corpus | ⬜ |
| NETH-02 (D-07) | no_proxy validation agrees with enforcement | unit | `cargo test -p nono-sandbox-proxy --lib config::` | ❌ W0 | ⬜ |
| NETH-02 (D-09/D-24) | Resolution failure is denied on direct paths; the external path is name-only | unit | `cargo test -p nono-sandbox-proxy --lib` | ❌ W0 | ⬜ |
| NETH-03 | A host:port deny wins under a wildcard allow; a bare-host deny blocks all ports; a host:port entry in an allow list is fatal | unit + CLI | `cargo test -p nono-sandbox --lib net_filter` ; `cargo test -p nono-sandbox-cli --bin nono network_policy::` ; `cargo test -p nono-sandbox-cli --bin nono proxy_runtime::` | ❌ W0 | ⬜ |
| NETH-04 | An inverted or zero-end range is rejected on every platform; start == end is valid | unit | `cargo test -p nono-sandbox --lib capability::tests::test_localhost_port_range` | ⚠ extend | ⬜ |
| NETH-04 | The WFP emitter refuses an ill-formed range and the install fails | unit (Windows) | `cargo test -p nono-sandbox-cli --bin nono-wfp-service port_range` | ❌ W0 | ⬜ |
| NETH-05 #1392 | Upstream proxy + block-net errors, naming both flags | unit | `cargo test -p nono-sandbox-cli --bin nono proxy_runtime::` | ❌ W0 | ⬜ |
| NETH-05 #1497 | A credential-only config stays allow-all; the upstream is not auto-added (D-23 characterization) | unit | `cargo test -p nono-sandbox-cli --bin nono proxy_runtime::` | ❌ W0 (green pre-change, a D-04 exception) | ⬜ |
| NETH-05 #1789 | An unverified pack cannot contribute credential routes via `nono proxy --profile` | unit | `cargo test -p nono-sandbox-cli --bin nono proxy_command::` (verify it runs ≥ 1 test) | ❌ W0 | ⬜ |
| NETH-05 #1428 | Rate limit applies; a bad config is a load error; no secret appears in reasons | unit | `cargo test -p nono-sandbox-proxy --lib` | ❌ W0 + 121 needles | ⬜ |
| NETH-05 #1976/#1913/#1682 | Chunked decode works; the query string is kept; the audit toggle works | unit | `cargo test -p nono-sandbox-proxy --lib oauth2::` ; `... --lib audit::` (verify both selectors) | ❌ W0 | ⬜ |
| guard | The credential-mint ordering source scan still passes | integration | `cargo test -p nono-sandbox-proxy --test spiffe_integration` | ✅ | ⬜ |
| NETH-06 | `cargo audit` is clean | tool | `cargo audit` (exit 0) | n/a | ⬜ |
| NETH-07 (a) | A golden 0.8 bundle (keyed and keyless) verifies after the bump | unit | `cargo test -p nono-sandbox --lib trust::` + new `crates/nono/tests/` golden test | ❌ W0 (mint on 0.8 first) | ⬜ |
| NETH-07 (b) | Sign → verify round-trips | unit | `cargo test -p nono-sandbox --lib trust::signing` | ✅ (needs API edits) | ⬜ |
| NETH-07 (c) | nono-py rebuilds and its tests pass | integration | in `../nono-py`: `uv run maturin build` then `uv run pytest tests/ -v` | ✅ (baseline needed) | ⬜ |
| NETH-07 | Trust-root and attestation integration tests pass | integration | `cargo test -p nono-sandbox-cli --test setup_trust_root --test offline_verify_extended_trust_bundle --test keyless_verify --test keyless_offline_invariant --test audit_attestation` | ✅ | ⬜ |

*Status: ⬜ pending · ✅ green · ❌ red · ⚠️ flaky*

---

## Wave 0 Requirements

- [ ] Golden sigstore fixtures minted on the **0.8** stack before any sigstore edit: a keyed DSSE bundle with its SPKI key, plus one public-good keyless bundle, its artifact and trusted root, with a `.SOURCE` note, under `crates/nono/tests/fixtures/`.
- [ ] Recording-resolver tests for both modes, and a host-normalization literal-verdict corpus. These must be RED first.
- [ ] Port-range cases for both `capability.rs` entry points, and the WFP refusal test.
- [ ] D-12 fatal-error tests covering CLI flags, profiles and an embedded-policy sweep.
- [ ] Characterization tests for #1497 and #1913, documented as D-04 exceptions.
- [ ] A nono-py baseline run (`maturin build` + pytest) on the pre-bump tree.

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| WFP range refusal on a live service install | NETH-04 | Needs an admin, Windows-host service install | Optional. The unit test is the gate. |

---

## Validation Sign-Off

- [ ] All tasks have `<automated>` verify or Wave 0 dependencies
- [ ] Sampling continuity: no 3 consecutive tasks without automated verify
- [ ] Wave 0 covers all MISSING references
- [ ] No watch-mode flags
- [ ] Feedback latency < 300s
- [ ] `nyquist_compliant: true` set in frontmatter

**Approval:** pending
