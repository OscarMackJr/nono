---
phase: 123
slug: pack-profile-snapshot-and-audit-integrity
status: complete
nyquist_compliant: true
wave_0_complete: true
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
| INTEG-01 | traversal and Windows-unsafe pack components rejected; install dir is structurally contained in the canonical store root; all callers go through the choke point; an invalid installed pack can still be removed | unit | `cargo test -p nono-sandbox-cli --bin nono package::tests::` / `package_cmd::tests::` | ✅ green |
| INTEG-02 | unreadable entries are counted, not dropped; links are not followed; cycles terminate; retention refuses to prune when the size is unknown | unit | `cargo test -p nono-sandbox-cli --bin nono state_paths::tests::dir_size` / `rollback_runtime::tests::auto_prune` / `audit_commands::tests::max_total_size` | ✅ green |
| INTEG-03 | walker never reads through a symlink, junction or reparse point; a junction as the tracked root is skipped; links are recorded; preflight agrees with the walker | unit | `cargo test -p nono-sandbox --lib undo::snapshot::tests::` / `cargo test -p nono-sandbox-cli --bin nono rollback_preflight::tests` | ✅ green |
| INTEG-04 | finalize failure with child exit 0 → 74, child non-zero → child's code, plus the stderr line; Windows audit-append failure denies before brokering; Approved recorded before the broker call; compensating event on flip | unit + integration | `cargo test -p nono-sandbox-cli --bin nono supervised_runtime::tests::finalization` / `capability_handler_tests::` | ✅ green |
| INTEG-05 | per-variant golden vectors (minimal + populated) for all 8 fork `AuditEventPayload` variants; round-trip; exhaustive match | unit | `cargo test -p nono-sandbox --lib audit::tests::audit_event_payload_golden_vectors` | ✅ green |
| INTEG-06 | each batch PR absorbed with tests, or dispositioned with a rationale | unit + doc | `cargo test -p nono-sandbox --lib env_glob::tests::` / `scrub::tests::`; `cargo test -p nono-sandbox-cli --bin nono env_sanitization::tests::` / `profile::tests::extends_` / `profile::tests::redaction_` / `hook_script` / `launch_runtime::redaction_tests`; dispositions in `123-INTEG06-DISPOSITIONS.md` | ✅ green |

*Status: ⬜ pending · ✅ green · ❌ red · ⚠️ flaky*

### Plan/task map (final status, re-run 2026-10-17 on the final tree)

Every selector below exited 0 AND ran >= 1 test (counts in parentheses). Perturbation proof for each row is in `123-PERTURBATION-EVIDENCE.md` (section named for the requirement); survivors and not-locally-reachable rows are recorded there, not hidden.

| Requirement | Plans (tasks) | Selector re-run (tests) | Status |
|---|---|---|---|
| INTEG-01 | 01 (tasks 1-3), 15 (1, 1b) | `package::tests::` (13); `package_cmd::tests::` (14) | ✅ green; perturbation survivors: single-layer (14b-ii, 15a), equivalent (16a), install-time `final_root` not unit-reachable (20) |
| INTEG-02 | 05 (1-3), 10 (1-2), 15 (2) | `state_paths::tests::dir_size` (5); `rollback_runtime::tests::auto_prune` (4); `audit_commands::tests::max_total_size` (7) | ✅ green; the dir-size link skip (row 3) survives on this host; `enforce_rollback_limits` / `cmd_cleanup` wiring has no behavioural test |
| INTEG-03 | 02 (1-3), 09 (1-2), 15 (3, 3b) | core `undo::snapshot::tests::` (42); `rollback_preflight::tests` (13) | ✅ green; layered-enforcement survivors and non-symlink reparse classes recorded; Unix `cfg(unix)` tests not executed locally |
| INTEG-04 | 06 (1-2), 07 (1-2), 16 (1, 1b) | `supervised_runtime::tests::finalization` (5); `capability_handler_tests::` (48) | ✅ green; OPEN GAP: row 11b SURVIVED (a real append error swallowed in the production `strict_append` closure turns 0 tests red); Unix-only rows 7 and 9 not locally reachable; Unix capability-decision recording is Phase 125 |
| INTEG-05 | 03 (1-3), 16 (2, 2b) | `audit::tests::audit_event_payload_golden_vectors` (1); full `audit::tests::` (18) | ✅ green; vectors only executed on Windows |
| INTEG-06 | 04 (1-2), 08 (1-3), 10, 11 (1-3), 12, 13, 14, 17 (1, 1b, 1c, 2) | `env_glob::tests::` (7); `scrub::tests::` (13); `env_sanitization::tests::` (47); `profile::tests::extends_` (7); `profile::tests::redaction_` (5); `hook_script` (8); `launch_runtime::redaction_tests` (2); `config::user::tests::redaction` (2) | ✅ green; known gap: Windows session metadata ignores custom redaction (follow-up in dispositions) |

Phase gate results (fmt, workspace clippy, both cross clippy gates, tests, baseline comparison against the phase base, the integration sweep that did not complete) are in the `## Phase gate` section of `123-PERTURBATION-EVIDENCE.md`. Both cross-target clippy gates were run locally; with `--all-targets` they report only the 3 pre-existing dead-code errors in `crates/nono-cli/tests/boundary_pointer_banner.rs` (Phase 119 plan 04); without `--all-targets` both exit 0.

---

## Wave 0 Requirements

- [x] link/reparse-point classification helper + unit tests (core `undo`) -- `nono::undo::link` (plan 02)
- [x] Windows junction fixture helper (fails, never skips, if creation fails) -- core `undo::link` cfg(test) fixtures and `crate::test_links` (plans 01, 02)
- [x] read-only-file `AuditRecorder` for strict-append failure injection (not a production backdoor) -- built in-module in `append_failure_returns_err_and_leaves_state_unchanged` (plan 03); NOT a reusable constructor, which is why INTEG-04 row 11b stays an open gap
- [x] `123-PERTURBATION-EVIDENCE.md`, `123-INTEG06-DISPOSITIONS.md` (Phase 122 formats)

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| Non-symlink reparse points (OneDrive placeholder, dedup) are not traversed | INTEG-03 | can't create these fixtures on the dev host | the attribute branch is unit-tested with a stubbed attribute value; live check is optional |

---

## Validation Sign-Off

- [x] All tasks have `<automated>` verify or Wave 0 dependencies
- [x] Sampling continuity: no 3 consecutive tasks without automated verify
- [x] Wave 0 covers all MISSING references
- [x] No watch-mode flags
- [x] Every selector runs ≥1 test
- [x] `nyquist_compliant: true` set in frontmatter

**Approval:** signed off at plan 123-17 (2026-10-17) with the open gaps listed above recorded, not closed.
