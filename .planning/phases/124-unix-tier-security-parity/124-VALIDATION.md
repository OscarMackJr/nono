---
phase: 124
slug: unix-tier-security-parity
status: draft
nyquist_compliant: false
wave_0_complete: false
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

The planner fills this in, one row per task. It follows the RESEARCH "Phase Requirements to Test Map".

| Task ID | Plan | Wave | Requirement | Threat Ref | Secure Behavior | Test Type | Automated Command | File Exists | Status |
|---------|------|------|-------------|------------|-----------------|-----------|-------------------|-------------|--------|
| _(planner)_ | | | | | | | | | ⬜ pending |

*Status: ⬜ pending · ✅ green · ❌ red · ⚠️ flaky*

---

## Wave 0 Requirements

- [ ] A test-only BPF interpreter in the `linux.rs` tests. It must cover `BPF_ALU|BPF_AND` and `JSET`.
- [ ] A module without `cfg(target_os)` for `is_network_platform_rule` and the partition, `escape_seatbelt_regex_path`, `emit_macos_deny_rules_for_path` and `emit_macos_socket_bypass_rules`.
- [ ] A non-test constructor for `HookWriteScope`.
- [ ] Move the ~8 `dynamic_tokens` fixtures to real tempfiles, and change the signatures so they match across the cfg arms, including the Windows stub.
- [ ] Rewrite `test_bpf_filter_instruction_count`, the builder slot-index tests, and the documentation of `test_supervisor_loop_proxy_only_v4_no_deadlock`.
- [ ] 124-HUMAN-UAT.md and 124-UNIXP03-DISPOSITIONS.md.

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| A socket under a denied directory is refused (SC1), and a bypass control socket is allowed | UNIXP-01 | It only runs on macOS; the host has none, and the push hold blocks macOS CI (D-06) | Run `cargo test -p nono-sandbox-cli --test socket_access_run filesystem_directory_deny` on macOS |
| Seatbelt accepts the `"`-escaped regex and the path is still matched | UNIXP-03 #1637 | Seatbelt parser semantics | Run the profile on macOS with a path containing `"` |
| Group-sourced keychain caps are ignored and a covering directory grant counts | UNIXP-03 #1539 | macOS keychain | Run the macOS unit test on a Mac |

---

## Validation Sign-Off

- [ ] All tasks have an `<automated>` verify or a Wave 0 dependency
- [ ] Sampling continuity: no 3 consecutive tasks without an automated verify
- [ ] Wave 0 covers all MISSING references
- [ ] No watch-mode flags
- [ ] Every new test has a perturbation proof (D-01), and the macOS-only rows are labelled compile-only
- [ ] `nyquist_compliant: true` is set in the frontmatter

**Approval:** pending
