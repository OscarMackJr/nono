---
phase: 124-unix-tier-security-parity
verified: 2026-10-19T00:00:00Z
status: human_needed
score: 3/3 must-haves verified in code (SC1 compiled-only on macOS; runtime unverified)
overrides_applied: 0
gaps: []
human_verification:
  - test: "UNIXP-01 SC1 on a Mac: filesystem_directory_deny_blocks_nested_unix_socket_connect_on_macos and the bypass re-allow test"
    expected: "connect to a socket under a denied directory is refused; granted control socket re-allowed"
    why_human: "macOS can only be compiled on this host (D-06)"
  - test: "Review-fix CR-01 (git config -z NUL-record parser) and WR-01 (@git:toplevel ancestry validation) on real git"
    expected: "forged scope line inside a value yields no grant; core.worktree redirect of toplevel is dropped"
    why_human: "Trust-boundary logic; fixer flagged 'requires human verification'. Not listed in 124-HUMAN-UAT.md"
  - test: "WR-02 residual: i386/x32 openat bypasses the openat-notify supervisor (D-17 ALLOW on mismatch)"
    expected: "operator decision: kill/errno on mismatch when a trust interceptor is active, or document"
    why_human: "Operator decision conflicting with locked D-17; not listed in 124-HUMAN-UAT.md"
  - test: "The 12 rows already in 124-HUMAN-UAT.md (macOS keychain/atomic-write/escaper, 32-bit seccomp, ProxyOnly under kernel notifier, self-skipping tests)"
    expected: "per-row expectations in that file"
    why_human: "Host-gated; all OUTSTANDING"
---

# Phase 124: Unix-Tier Security Parity Verification Report

**Phase Goal:** Linux and macOS tiers close the advisories and Seatbelt/seccomp gaps that Windows does not have.
**Status:** human_needed. No code gaps found. Re-verification: No.

## Observable Truths

| # | Truth (ROADMAP SC) | Status | Evidence |
|---|---|---|---|
| 1 | macOS integration test connects to a socket under a denied directory and is refused | VERIFIED in code, UNVERIFIED at runtime | `policy.rs::emit_macos_deny_rules_for_path` emits `(deny network-outbound (subpath ..))` for dirs (line ~849); test `filesystem_directory_deny_blocks_nested_unix_socket_connect_on_macos` exists at `crates/nono-cli/tests/socket_access_run.rs:254`. Compiled with cargo-zigbuild only; running it is HUMAN-UAT 1. `cargo test -p nono-sandbox --lib seatbelt_rules`: 14 passed |
| 2 | `@git:hooks-path` from an agent-writable origin is dropped | VERIFIED | `dynamic_tokens.rs`: `origin_is_agent_writable`, `resolve_write_scope`, wired from `capability_ext.rs` (imports at 22/26/56, call at 110). `cargo test -p nono-sandbox-cli --bin nono dynamic_token`: 64 passed / 0 failed (includes `real_git_forged_scope_line_in_value_yields_no_grant`); fixer reports container 73/73 |
| 3 | Both cross-target clippy gates pass | VERIFIED (per fixer and plan 08 logs; not re-run by me) | Both gates report only the 3 accepted `boundary_pointer_banner.rs` dead-code errors. Note this is "pass modulo accepted errors", not a strictly green gate |

## Requirements

| Req | Status | Evidence |
|---|---|---|
| UNIXP-01 | SATISFIED in code; macOS runtime pending | see SC1 |
| UNIXP-02 | SATISFIED | see SC2; GHSA-222m/7cwr guard plus CR-01/WR-01 hardening |
| UNIXP-03 | SATISFIED | 124-UNIXP03-DISPOSITIONS.md gives per-PR dispositions; spot-checked symbols exist (`prepend_seccomp_arch_guard`, `seccomp_proxy_fallback_required`, arch_guard has 38 references in linux.rs). `git diff 9b2c0c25..HEAD -- bindings/c` is empty, so no binding rebuild is required. #1876 DEFER and the protected-root wiring DEFER (D-16) are recorded |

## Gate Results

Host `nono-sandbox --lib` 955/0; `nono --bin` 2014 passed / 9 failed (documented Windows baseline); fmt clean (orchestrator). Container cross tests: lib 917 passed; CLI bin 1 container-HOME failure in an untouched file.

## Findings

- WARNING (documentation gap): 124-HUMAN-UAT.md does not list the review-fix items CR-01 and WR-01 (both flagged "requires human verification" in 124-REVIEW-FIX.md) nor the WR-02 residual. It also says `total: 13` while the table has 12 numbered rows plus 6b. Operator should add them.
- WARNING (residual security, operator decision): WR-02. i386/x32 `openat` skips the supervisor USER_NOTIF path (D-17 ALLOW on mismatch); Landlock still applies. Deferred, not a regression from this phase.
- INFO: Protected-root deny chain (`emit_protected_root_deny_rules`) remains unwired (D-16 DEFER), so protected roots do not block socket connects. Disclosed in dispositions.
- INFO: Evidence for 32-bit/x32 seccomp and ProxyOnly connect is a test-only BPF interpreter and decision-function tests, not kernel runs.

## Gaps Summary

No code gaps. Phase goal is achieved in code, but SC1 and several macOS/Linux-host behaviours cannot be proven on this host, and the two review-fix trust-boundary changes need human review. Status is human_needed.

_Verifier: Claude (gsd-verifier)_
