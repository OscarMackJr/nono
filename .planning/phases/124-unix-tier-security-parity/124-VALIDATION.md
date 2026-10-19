---
phase: 124
slug: unix-tier-security-parity
status: approved
nyquist_compliant: true
wave_0_complete: true
created: 2026-10-18
---

# Phase 124 — Validation Strategy

> This is the per-phase validation contract for feedback sampling during execution. The source is the `## Validation Architecture` section of 124-RESEARCH.md, which has the full requirement-to-test map and the perturbation strategy.

---

## Test Infrastructure

| Property | Value |
|----------|-------|
| **Framework** | Rust built-in test runner |
| **Config file** | workspace `Cargo.toml`, `Cross.toml` |
| **Quick run command (Windows host)** | `cargo test -p nono-sandbox-cli --bin nono <module>::` / `cargo test -p nono-sandbox --lib <filter>` |
| **Linux container** | `cross test -p nono-sandbox --lib --target x86_64-unknown-linux-gnu sandbox::linux::tests::` and `cross test -p nono-sandbox-cli --bin nono <module>:: --target x86_64-unknown-linux-gnu` |
| **macOS** | compile-only: `cargo-zigbuild clippy --workspace --all-targets --target x86_64-apple-darwin` (SDKROOT unset) |
| **Full suite command** | `cargo test -p nono-sandbox --lib` + `cargo test -p nono-sandbox-cli --bin nono` + both cross clippy gates + `cargo fmt --all --check` |
| **Estimated runtime** | ~15 min on the host; ~40 min for a cold Linux container build |

Every selector must report at least 1 test run, so check the "N passed" line. A wrong selector exits 0 with 0 tests.

---

## Sampling Rate

- **After every task commit:** run the touched module's selector on the Windows host (UNIXP-01/02) or under `cross test` (the Linux items), plus `cargo fmt --all --check`.
- **After every plan wave:** run the host suites, the `cross test` runs of the Linux modules, and both cross clippy gates.
- **Before `/gsd-verify-work`:** the full suite must be green. The only failures allowed are the documented Windows baseline failures, and none may be new.
- **Max feedback latency:** one module selector.

---

## Per-Task Verification Map

One row per task, filled by the planner from the RESEARCH "Phase Requirements to Test Map". Plan 08 Task 3 updates the Status column.

| Task ID | Plan | Wave | Requirement | Threat Ref | Secure Behavior | Test Type | Automated Command | File Exists | Status |
|---------|------|------|-------------|------------|-----------------|-----------|-------------------|-------------|--------|
| 01-T1 | 01 | 1 | UNIXP-01 | T-124-01-01..03 | RED tests + stubs for partition, escaper corpus, deny emitter, bypass | unit (host) + macOS compile-only | `cargo test -p nono-sandbox --lib sandbox::seatbelt_rules::tests::is_network_platform_rule_classifies` | W0 creates | ✅ green |
| 01-T2 | 01 | 1 | UNIXP-01 | T-124-01-03 | network platform rules after the network section; single lib escaper | unit (host) | `cargo test -p nono-sandbox --lib sandbox::seatbelt_rules::` | W0 creates | ✅ green |
| 01-T3 | 01 | 1 | UNIXP-01 / UNIXP-03 #1637 escape | T-124-01-01,02,04,06 | dir deny emits subpath net deny; shared leaf rule; bypass; one CLI escaper; D-11 characterization; both cross gates | unit (host) + cross clippy x2 | `cargo test -p nono-sandbox-cli --bin nono policy::tests::emit_macos_deny` | W0 creates | ✅ green (host + cross clippy; macOS parts compile-only, HUMAN-UAT 1-4) |
| 01-UAT | 01 | 1 | UNIXP-01 SC1 | T-124-01-02 | connect under a denied directory refused; bypass control socket allowed | integration (macOS only) | `cargo test -p nono-sandbox-cli --test socket_access_run filesystem_directory_deny` (macOS; compile-only here, HUMAN-UAT 1-2) | W0 creates | compile-only (macOS runtime OUTSTANDING, HUMAN-UAT 1-2) |
| 02-T1 | 02 | 1 | UNIXP-03 #1590/#1636 | T-124-02-01,03 | BPF interpreter + RED arch-guard/tcp-only tests | unit (container) | `cross test -p nono-sandbox --lib --target x86_64-unknown-linux-gnu sandbox::linux::tests::arch_guard` | W0 creates | ✅ green |
| 02-T2 | 02 | 1 | UNIXP-03 #1636 | T-124-02-01,02,03,05 | all five builders guarded; typed installers; per-builder mismatch table | unit (container) | `cross test -p nono-sandbox --lib --target x86_64-unknown-linux-gnu sandbox::linux::tests::arch_guard` | W0 creates | ✅ green |
| 02-T2b | 02 | 1 | UNIXP-03 #1636 | T-124-02-02 | only set_mode_filter(&ArchGuarded) holds SYS_seccomp (source-scan) | unit (container) | `cross test -p nono-sandbox --lib --target x86_64-unknown-linux-gnu sandbox::linux::tests::seccomp_syscall_only` | W0 creates | ✅ green |
| 02-T3 | 02 | 1 | UNIXP-03 #1590 | T-124-02-04,06 | TcpOnly/BlockAll baseline under Landlock V4+; both cross gates | unit (container) + cross clippy x2 | `cross test -p nono-sandbox --lib --target x86_64-unknown-linux-gnu sandbox::linux::tests::tcp_only_baseline` | W0 creates | ✅ green |
| 03-T1 | 03 | 2 | UNIXP-02 | T-124-03-01..04 | non-test HookWriteScope ctor, real-file fixtures, RED drop tests | unit (host + container) | `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::tests::drops_values_from_agent_writable_origin` | W0 creates | ✅ green |
| 03-T2 | 03 | 2 | UNIXP-02 SC2 | T-124-03-01..03,06 | scope-gated parser, per-kind drop policy, fixed-point snapshot | unit (host) | `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::tests::` | W0 creates | ✅ green |
| 03-T3 | 03 | 2 | UNIXP-02 SC2 | T-124-03-02,03,05,07 | one snapshot threaded through all 8 callers on both cfg arms; container git preflight; deny keeps, bypass drops; both cross gates | unit (container) + cross clippy x2 | `cross test -p nono-sandbox-cli --bin nono capability_ext::tests::dynamic_token --target x86_64-unknown-linux-gnu` | W0 creates | ✅ green |
| 04-T1 | 04 | 3 | UNIXP-02 | T-124-04-01..04 | RED spawn/PATH/GIT_* scrub and redirect-check tests | unit (host + container) | `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::tests::post_resolution_check` | W0 creates | ✅ green |
| 04-T2 | 04 | 3 | UNIXP-02 | T-124-04-01..05 | single git constructor, absolute non-writable git, GIT_* scrubbed, planted worktree redirect dropped; both cross gates | unit + real git (host + container) + cross clippy x2 | `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::tests::git_spawn` | W0 creates | ✅ green |
| 05-T1 | 05 | 2 | UNIXP-03 #1631/#2042 | T-124-05-01,02,04 | SupervisorConfig connect fields at all 11 Linux sites (compile-based check); RED decision tests | unit (container) | `cross test -p nono-sandbox-cli --bin nono exec_strategy::supervisor_linux::tests::proxy_only --target x86_64-unknown-linux-gnu` | W0 creates | ✅ green |
| 05-T2 | 05 | 2 | UNIXP-03 #1631/#2042 | T-124-05-01..05 | ProxyOnly check always runs; open ports/ranges honoured with loopback conjunct; WSL2 untouched; stale test rewritten; both cross gates | unit (container) + cross clippy x2 | `cross test -p nono-sandbox-cli --bin nono execution_runtime::tests::proxy_fallback --target x86_64-unknown-linux-gnu` | W0 creates | ✅ green |
| 06-T1 | 06 | 3 | UNIXP-03 #1539/#1637/#1657 | T-124-06-01..05 | RED keychain, atomic temp and call-site tests | unit (host) + macOS compile-only | `cargo test -p nono-sandbox --lib sandbox::seatbelt_rules::tests::keychain_predicate` | W0 creates | ✅ green (host; macOS parts compile-only, HUMAN-UAT 5-6b) |
| 06-T2 | 06 | 3 | UNIXP-03 #1539/#1637/#1657 | T-124-06-01..05 | group caps ignored, hex-suffix temp rules, 4 call sites, unlink rule; both cross gates | unit (host) + cross clippy x2 | `cargo test -p nono-sandbox-cli --bin nono policy::tests::atomic_temp` | W0 creates | ✅ green (host + cross clippy; macOS parts compile-only, HUMAN-UAT 5-6b) |
| 07-T1 | 07 | 4 | UNIXP-01/02/03 | T-124-07-01..03 | host perturbation rows, each restored | perturbation (host) | `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::tests::` | W0 creates | ✅ green |
| 07-T2 | 07 | 4 | UNIXP-03/02 | T-124-07-01..03 | container perturbation rows, each restored; macOS rows compile-only | perturbation (container) | `cross test -p nono-sandbox --lib --target x86_64-unknown-linux-gnu sandbox::linux::tests::arch_guard` | W0 creates | ✅ green (container rows run; macOS rows compile-only) |
| 08-T1 | 08 | 5 | UNIXP-01/02/03 | T-124-08-01,02 | dispositions + HUMAN-UAT docs | doc checks | `grep -c "^| " .planning/phases/124-unix-tier-security-parity/124-UNIXP03-DISPOSITIONS.md` | W0 creates | ✅ green |
| 08-T2 | 08 | 5 | UNIXP-03 SC3 | T-124-08-03,04 | full host + container suites; both cross clippy gates; fmt; bindings/c untouched | gate | `cargo fmt --all -- --check` + both cross clippy gates | n/a | ✅ green (host lib + bin, both clippy gates, container suites, fmt, bindings/c empty; `cargo test --workspace --all-targets` integration sweep stalled in env_vars and was killed, see 124-08-SUMMARY) |
| 08-T3 | 08 | 5 | UNIXP-01/02/03 | T-124-08-01 | VALIDATION sign-off; macOS rows labelled compile-only | doc checks | `grep -c "nyquist_compliant: true" .planning/phases/124-unix-tier-security-parity/124-VALIDATION.md` | n/a | ✅ green |

*Status: ⬜ pending · ✅ green · ❌ red · ⚠️ flaky*

---

## Wave 0 Requirements

- [x] A test-only BPF interpreter in the `linux.rs` tests. It must cover `BPF_ALU|BPF_AND` and `JSET`.
- [x] A module without `cfg(target_os)` for `is_network_platform_rule` and the partition, `escape_seatbelt_regex_path`, `emit_macos_deny_rules_for_path` and `emit_macos_socket_bypass_rules`.
- [x] A non-test constructor for `HookWriteScope`.
- [x] Move the ~8 `dynamic_tokens` fixtures to real tempfiles, and change the signatures so they match across the cfg arms, including the Windows stub.
- [x] Rewrite `test_bpf_filter_instruction_count`, the builder slot-index tests, and the documentation of `test_supervisor_loop_proxy_only_v4_no_deadlock`.
- [x] 124-HUMAN-UAT.md and 124-UNIXP03-DISPOSITIONS.md.

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| A socket under a denied directory is refused (SC1), and a bypass control socket is allowed | UNIXP-01 | It only runs on macOS; the host has none, and the push hold blocks macOS CI (D-06) | Run `cargo test -p nono-sandbox-cli --test socket_access_run filesystem_directory_deny` on macOS |
| Seatbelt accepts the `"`-escaped regex and the path is still matched | UNIXP-03 #1637 | Seatbelt parser semantics | Run the profile on macOS with a path containing `"` |
| Group-sourced keychain caps are ignored and a covering directory grant counts | UNIXP-03 #1539 | macOS keychain | Run the macOS unit test on a Mac |

---

## Validation Sign-Off

- [x] All tasks have an `<automated>` verify or a Wave 0 dependency
- [x] Sampling continuity: no 3 consecutive tasks without an automated verify
- [x] Wave 0 covers all MISSING references
- [x] No watch-mode flags
- [x] Every new test has a perturbation proof (D-01), and the macOS-only rows are labelled compile-only (124-PERTURBATION-EVIDENCE.md; macOS-only rows compile-only; documented SURVIVED/EQUIVALENT rows 3a, 17b, 18, and residual capability_ext tests listed there)
  - Qualification (not a blocker): three capability_ext tests (`dynamic_token_snapshot_independent_of_list_order`, `dynamic_token_hooks_path_dropped_when_origin_writable`, `dynamic_token_hooks_path_kept_when_origin_not_writable`) have no container mutation that kills them (their properties are killed at unit level, host rows 11-14b); the fork-based seccomp tests that self-skip were not used as targets; rows 3a, 17b, 18 are recorded SURVIVED or EQUIVALENT.
- [x] `nyquist_compliant: true` is set in the frontmatter

**Approval:** approved 2026-10-19 by the plan-08 executor (macOS runtime items outstanding in 124-HUMAN-UAT.md)
