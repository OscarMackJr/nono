---
phase: 121
slug: proxy-path-policy-pack-trust-fail-closed
status: draft
nyquist_compliant: false
wave_0_complete: false
created: 2026-10-15
---

# Phase 121 — Validation Strategy

> Per-phase validation contract for feedback sampling during execution.

---

## Test Infrastructure

| Property | Value |
|----------|-------|
| **Framework** | Rust built-in test runner (cargo/rustc 1.98.1); `#[tokio::test]` for proxy e2e |
| **Config file** | none (workspace `Cargo.toml`). Packages: `nono-sandbox-cli` (bin only, no lib target), `nono-sandbox-proxy`, `nono-sandbox` |
| **Quick run command (pack trust)** | `cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_` |
| **Quick run command (proxy)** | `cargo test -p nono-sandbox-proxy --lib -- config::endpoint_regression config::tests:: reverse::` |
| **Full suite command** | `cargo test --workspace` (compare against the known Windows baseline failures in nono-cli, ~11) |
| **Estimated runtime** | ~10 s per quick run; full suite several minutes |

**Selector rule:** a test command passes only if it exits 0 AND its output shows `running N tests` with N ≥ 1. A wrong selector passes with 0 tests run.

---

## Sampling Rate

- **After every task commit:** run the matching quick-run command (it must report ≥ 1 test).
- **After every plan wave:** run both quick runs plus `cargo fmt --all -- --check`.
- **Before `/gsd-verify-work`:**
  - `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`
  - full tests compared against the baseline
  - cross-target clippy on linux-gnu (`cross`) and apple-darwin (`cargo-zigbuild`), because `profile_runtime.rs` contains cfg-gated code
  - the D-09 perturbation evidence
  - the D-19 read-only `gh api` status check
- **Max feedback latency:** ~30 s for quick runs.

---

## Per-Task Verification Map

Task IDs are filled in by the planner/executor. Requirement-level map:

| Requirement | Secure Behavior | Test Type | Automated Command | File Exists | Status |
|-------------|-----------------|-----------|-------------------|-------------|--------|
| UPSEC-01 (a) | an unresolvable `installed_path` is an error | unit | `cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_stored_bundles_rejects_entry_with_unresolvable_installed_path` | ❌ W0 | ⬜ pending |
| UPSEC-01 (b) / D-23 | an empty bundle, or a missing or duplicate entry (including `package.json`), is rejected | unit | `cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_stored_bundles_rejects_` | ❌ W0 | ⬜ pending |
| UPSEC-01 (c) | hash and signer checks are bound to the same file; a mismatch is rejected | unit | same prefix | ❌ W0 | ⬜ pending |
| UPSEC-01 D-02 | an extra bundle entry is rejected, with the `--force` hint | unit | same prefix | ❌ W0 | ⬜ pending |
| UPSEC-01 D-20 | an unverified `groups.json` is not merged; load fails closed | unit | `cargo test -p nono-sandbox-cli --bin nono -- policy::tests::` (planner pins the exact name) | ❌ W0 | ⬜ pending |
| UPSEC-02 corpus | every row is checked on both evaluators, and the two agree | unit | `cargo test -p nono-sandbox-proxy --lib -- config::endpoint_regression` | ❌ W0 | ⬜ pending |
| UPSEC-02 gate (D-21) | reverting the gate turns a behavior test red at all 3 sites | unit/e2e | `cargo test -p nono-sandbox-proxy --lib -- reverse::` | partial | ⬜ pending |
| WR-03 (D-22) | a substituted path that is ambiguous is rejected at load | unit | `cargo test -p nono-sandbox-proxy --lib -- config::tests:: credential::tests::` | ❌ W0 | ⬜ pending |
| WR-05 / I-4 | zero-accept evidence, no timing assertions | e2e | `cargo test -p nono-sandbox-proxy --lib -- reverse::s2p_tests reverse::tests::ghsa` | modify | ⬜ pending |
| I-3 | the IPv6 test fails unless `NONO_TEST_SKIP_IPV6=1` is set | e2e | `cargo test -p nono-sandbox-proxy --lib -- reverse::s2p_tests::s2p_e2e_http_ipv6_loopback_route` | modify | ⬜ pending |
| WR-C / WR-D | encoded-phantom needles; a no-secret test per error site | unit | `cargo test -p nono-sandbox-proxy --lib -- reverse::wr02_tests oauth2::tests::` | ❌ W0 | ⬜ pending |
| UPSEC-03 | the table has 12 rows, each with a disposition | doc check | count table rows = 12, none blank | ❌ W0 | ⬜ pending |

*Status: ⬜ pending · ✅ green · ❌ red · ⚠️ flaky*

---

## Wave 0 Requirements

- [ ] `profile_runtime.rs` test helpers: a multi-artifact lockfile writer, a bundle writer, a sha256 helper
- [ ] `crates/nono-proxy/src/config/endpoint_regression.rs`, plus `#[cfg(test)] mod endpoint_regression;` in `config.rs`
- [ ] a header parameter on `wr02_tests::drive`; a post-fetch seam in `oauth2.rs`; a shared SPIFFE audit-path helper
- [ ] test seams for gate sites 2 and 3 (D-21)

No framework install is needed.

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| A genuinely signed pack still verifies and loads (positive path) | UPSEC-01 | No signed-pack fixture exists; a real Sigstore bundle cannot be forged in tests | `nono pull <signed ref> --force`, then run a profile that uses it; expect a clean load |
| D-09 perturbation proof per fix | UPSEC-02 | Requires a scratch revert and a git restore, run sequentially with no other `crates/` edits | Per the RESEARCH perturbation table: revert the hunk, run the suite, record the red rows, `git checkout --` the file |
| Advisory status check (D-19) | — | Read-only external state | `gh api` per D-19; record the state in VERIFICATION; restate the push hold |

---

## Validation Sign-Off

- [ ] All tasks have `<automated>` verify or Wave 0 dependencies
- [ ] Sampling continuity: no 3 consecutive tasks without automated verify
- [ ] Wave 0 covers all MISSING references
- [ ] No watch-mode flags
- [ ] Feedback latency < 30s
- [ ] `nyquist_compliant: true` set in frontmatter

**Approval:** pending
