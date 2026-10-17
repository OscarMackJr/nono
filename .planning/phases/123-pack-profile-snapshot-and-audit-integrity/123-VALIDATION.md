---
phase: 123
slug: pack-profile-snapshot-and-audit-integrity
status: draft
nyquist_compliant: false
wave_0_complete: false
created: 2026-10-17
---

# Phase 123 — Validation Strategy

> Per-phase validation contract for feedback sampling during execution.
> Source of truth for the requirement→test map: `123-RESEARCH.md` § Validation Architecture.

---

## Test Infrastructure

| Property | Value |
|----------|-------|
| **Framework** | Rust built-in `cargo test` (+ `proptest`); CLI integration tests under `crates/nono-cli/tests/` |
| **Config file** | none (workspace `Cargo.toml`) |
| **Quick run command** | `cargo test -p nono-sandbox --lib <module>::tests` / `cargo test -p nono-sandbox-cli --bin nono <module>::tests` |
| **Full suite command** | `cargo test --workspace --all-targets` + `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` + `cargo fmt --all -- --check` |
| **Estimated runtime** | module-scoped ~30-120 s; full CLI sweep can stall ~25 min (prefer module-scoped per task) |

`make` is not installed on this host — use the cargo commands directly.

**Selector rule (D-01):** every command must exit 0 AND run ≥1 test. After writing a new test, re-run with `-- --list` and the exact filter. Package names are `nono-sandbox`, `nono-sandbox-proxy`, `nono-sandbox-cli` (`--bin nono`; no lib target).

---

## Sampling Rate

- **After every task commit:** module-scoped command for the touched files
- **After every plan wave:** `cargo test -p nono-sandbox --lib` + `cargo test -p nono-sandbox-cli --bin nono` filtered to touched modules; fmt check; workspace clippy
- **Cross-target (MUST):** any commit touching cfg-gated Unix code (`exec_strategy.rs`, `snapshot.rs` cfg blocks, `bindings/c`) → `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` and `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset)
- **Before `/gsd-verify-work`:** full suite green apart from the documented Windows baseline failures
- **Perturbation (D-01):** sequential, one at a time, clean tree first, recorded in `123-PERTURBATION-EVIDENCE.md`; nothing edits `crates/` while one runs

---

## Per-Task Verification Map

Filled in by the planner and executor against the plan task IDs. The requirement-level map is:

| Requirement | Secure Behavior | Test Type | Automated Command (prefix) | Status |
|-------------|-----------------|-----------|----------------------------|--------|
| INTEG-01 | traversal and Windows-unsafe pack components rejected; install dir is structurally contained in the canonical store root; all callers go through the choke point; an invalid installed pack can still be removed | unit | `cargo test -p nono-sandbox-cli --bin nono package::tests::` / `package_cmd::tests::` | ⬜ pending |
| INTEG-02 | unreadable entries are counted, not dropped; links are not followed; cycles terminate; retention refuses to prune when the size is unknown | unit | `cargo test -p nono-sandbox-cli --bin nono state_paths::tests::dir_size` / `rollback_runtime::tests::auto_prune` / `audit_commands::tests::max_total_size` | ⬜ pending |
| INTEG-03 | walker never reads through a symlink, junction or reparse point; a junction as the tracked root is skipped; links are recorded; preflight agrees with the walker | unit | `cargo test -p nono-sandbox --lib undo::snapshot::tests::` / `cargo test -p nono-sandbox-cli --bin nono rollback_preflight::tests` | ⬜ pending |
| INTEG-04 | finalize failure with child exit 0 → 74, child non-zero → child's code, plus the stderr line; Windows audit-append failure denies before brokering; Approved recorded before the broker call; compensating event on flip | unit + integration | `cargo test -p nono-sandbox-cli --bin nono supervised_runtime::tests::finalization` / `capability_handler_tests::` | ⬜ pending |
| INTEG-05 | per-variant golden vectors (minimal + populated) for all 8 fork `AuditEventPayload` variants; round-trip; exhaustive match | unit | `cargo test -p nono-sandbox --lib audit::tests::audit_event_payload_golden_vectors` | ⬜ pending |
| INTEG-06 | each batch PR absorbed with tests, or dispositioned with a rationale | unit + doc | see RESEARCH Validation table rows | ⬜ pending |

*Status: ⬜ pending · ✅ green · ❌ red · ⚠️ flaky*

---

## Wave 0 Requirements

- [ ] link/reparse-point classification helper + unit tests (core `undo`)
- [ ] Windows junction fixture helper (fails, never skips, if creation fails)
- [ ] read-only-file `AuditRecorder` test constructor for strict-append failure injection (not a production backdoor)
- [ ] `123-PERTURBATION-EVIDENCE.md`, `123-INTEG06-DISPOSITIONS.md` (Phase 122 formats)

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| Non-symlink reparse points (OneDrive placeholder, dedup) are not traversed | INTEG-03 | can't create these fixtures on the dev host | the attribute branch is unit-tested with a stubbed attribute value; live check is optional |

---

## Validation Sign-Off

- [ ] All tasks have `<automated>` verify or Wave 0 dependencies
- [ ] Sampling continuity: no 3 consecutive tasks without automated verify
- [ ] Wave 0 covers all MISSING references
- [ ] No watch-mode flags
- [ ] Every selector runs ≥1 test
- [ ] `nyquist_compliant: true` set in frontmatter

**Approval:** pending
