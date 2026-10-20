---
phase: 125
slug: supervisor-approval-prompts-diagnostics-on-windows
status: approved
nyquist_compliant: true
wave_0_complete: true
created: 2026-10-19
---

# Phase 125 — Validation Strategy

> Per-phase validation contract for feedback sampling during execution.
> The requirement → test map is in `125-RESEARCH.md` § Validation Architecture, which is the source of truth. This file is the sampling contract plus the sign-off.

---

## Test Infrastructure

| Property | Value |
|----------|-------|
| **Framework** | Rust built-in test harness (`cargo test`), with `tempfile` and `proptest` |
| **Config file** | none. Use the workspace `Cargo.toml`. `clippy.toml` disallows `env::set_var`, so use `test_env::EnvVarGuard`. |
| **Quick run command** | `cargo test -p nono-sandbox-cli --bin nono <module>::tests::` (must report `running N tests` with N ≥ 1) |
| **Full suite command** | `cargo test --workspace --all-targets --no-fail-fast`, captured once to a file |
| **Unix runtime** | `cross test -p nono-sandbox-cli --bin nono <selector> --target x86_64-unknown-linux-gnu` (linux-gnu container). macOS is compile-only (`cargo-zigbuild clippy --all-targets`, `SDKROOT` unset). |
| **Estimated runtime** | quick ~60-120 s (bin compile dominates); full suite ~10-25 min (the CLI integration sweep can stall; record PARTIAL if it does) |

---

## Sampling Rate

- **After every task commit:** the touched module's selector (`terminal_prompt::tests::`, `request_ids::tests::`, `query_ext::tests::`, `why_runtime::tests::`, `sandbox_state::tests::`, `supervisor::aipc_sdk::tests::`, ...).
- **After every plan wave:** `cargo test -p nono-sandbox-cli --bin nono` (failures equal the 9-name baseline) and `cargo test -p nono-sandbox --lib` (0 failures), plus `cargo fmt --all -- --check`. For waves that touch cfg-gated Unix code, also the `cross test` selectors for that wave and both cross clippy gates (the only accepted errors are the 3 in `boundary_pointer_banner.rs`).
- **Before `/gsd-verify-work`:** the full suite with `--workspace --all-targets --no-fail-fast` (this covers `bindings/c` for #1638). Failures must equal the baseline.
- **Max feedback latency:** ~120 s per task.

---

## Per-Task Verification Map

Executors fill this in as tasks land, one row per task. Each row names its requirement, its selector, whether it ran RED before the change (or "ALREADY SAFE characterization", the RED exception), and its perturbation proof ID in `125-PERTURBATION-EVIDENCE.md`.

| Task ID | Plan | Wave | Requirement | Threat Ref | Secure Behavior | Test Type | Automated Command | File Exists | Status |
|---------|------|------|-------------|------------|-----------------|-----------|-------------------|-------------|--------|
| 01-T1..T3 | 01 | 1 | APPR-01 | T-125-01 | Guarded consent reader: arm, flush, one write, fail closed | unit (FakeConsole) + openpty | `terminal_prompt::tests::`; `terminal_approval::tests::` | yes | green (live: HUMAN-UAT 1-3) |
| 02-T1..T3 | 02 | 2 | APPR-04 | T-125-02 | No over-broad grant or unsafe-domain suggestion | unit + tree scan | `query_ext::tests::`; `protected_paths::tests::overlap`; core `sandbox::windows::tests::` | yes | green |
| 03-T1..T3 | 03 | 3 | APPR-01 | T-125-03 | Every consent prompt via guarded reader, explicit yes | tree scan + unit | `consent_prompts_route_through_helper`; `profile_save_runtime::tests::confirm` | yes | green (Unix runtime compile-only, HUMAN-UAT 7) |
| 04-T1..T2 | 04 | 3 | APPR-04 | T-125-04 | Most-specific grant wins; Windows single-cap | unit (core + CLI) | `capability::tests::scan_covering`; `query::tests::`; `query_ext::tests::union` | yes | green (Unix union macOS: HUMAN-UAT 7) |
| 05-T1..T2 | 05 | 4 | APPR-04 | T-125-05 | why honours deny paths, domain lists, profile errors | unit | `why_runtime::tests::`; `query_ext::tests::allow_all`; `sandbox_state::` | yes | green |
| 06-T1..T2 | 06 | 4 | APPR-02 | T-125-06 | Bounded replay cache on both platforms; unique ids | unit + concurrency | `request_ids::tests::`; `capability_handler_tests`; `request_ids_unique_under_concurrency` | yes | green |
| 07-T1..T3 | 07 | 5 | APPR-03 | T-125-07 | Prompt/child-output arbitration; pump parks or denies | unit (gate/session) | `terminal_prompt::tests::`; `exec_strategy::supervisor::tests::` | yes | green on FakeConsole; live console HUMAN-UAT 1,2,4,5 |
| 08-T1..T3 | 08 | 5 | APPR-03 | T-125-08 | Unix relay drained, paused, always resumed around approvals | container unit | `cross test` `pty_proxy::tests::`; `exec_strategy::tests::approval` | yes | green in container; macOS compile-only, HUMAN-UAT 6,7,8 |
| 09-T1..T3 | 09 | 6 | APPR-04 | T-125-09 | Unix grant help guarded; protected-root refusal; allowed network never denied by load | container unit | `cross test` `diagnostic::formatter::tests::`, `profile_save_runtime::tests::`, `supervisor_linux::` | yes | green in container; macOS compile-only, HUMAN-UAT 7 |

*Status: pending · ✅ green · ❌ red · ⚠️ flaky*

---

## Wave 0 Requirements

- [x] `crates/nono-cli/src/terminal_prompt.rs`: the `PromptConsole` seam, `FakeConsole` with a queued-input model, and the whole-tree consent-prompt scan (D-06, D-10, D-24)
- [x] `crates/nono-cli/src/request_ids.rs`: the shared `MAX_TRACKED_REQUEST_IDS` and `check_and_record` (D-30)
- [x] `125-APPR-DISPOSITIONS.md` skeleton: one row per PR or commit (17), plus the D-27 core-lib row
- [x] `125-PERTURBATION-EVIDENCE.md` and `125-HUMAN-UAT.md` skeletons

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| Live type-ahead is discarded on a real Windows console, on both conhost and Windows Terminal | APPR-01 | `cargo test` has no console | Trigger an approval prompt. Type `y` + Enter before it appears. Expect the prompt to wait, and the queued key to be discarded. |
| Live type-ahead on Unix | APPR-01 | No Unix host here | Same as above, on Linux and macOS. |
| Shared-console residual (BrokerLaunch / direct arms) | APPR-03 | Needs a real console and an interactive child | Type during the prompt and observe where keystrokes go. Document the result (D-14c). |
| NoPty `nono shell` prompt with the polling pump parked | APPR-03 | Real console | Run `nono shell` (BrokerLaunchNoPty), trigger a prompt, and check that the answer reaches the prompt, not the child. |
| Unix prompt visual (no stale partial line) | APPR-03 | Visual, and D-28 deferred the slice that would fix it | Interactive Unix PTY session with a prompt mid-output. |
| macOS runtime of any Unix-shared changes | APPR-01/03/04 | Compile-only host; push hold | Run on macOS once the hold lifts. |

---

## Validation Sign-Off

- [x] All tasks have `<automated>` verify or Wave 0 dependencies
- [x] Sampling continuity: no 3 consecutive tasks without automated verify
- [x] Wave 0 covers all MISSING references
- [x] No watch-mode flags
- [x] Feedback latency < 120s
- [x] Every selector ran ≥ 1 test; every new test RED on pre-change (or recorded RED exception) with a perturbation proof
- [x] `nyquist_compliant: true` set in frontmatter

**Approval:** approved 2026-10-20 by the plan-11 executor (live-console and macOS runtime items outstanding in 125-HUMAN-UAT.md)
