---
phase: 124-unix-tier-security-parity
plan: 05
subsystem: seccomp-proxy-only
tags: [seccomp, proxy-only, open-port, UNIXP-03, "#1631", "#2042"]
requires: [124-02]
provides:
  - SupervisorConfig.proxy_connect_ports / proxy_connect_port_ranges
  - decide_network_notification connect arm honours loopback open ports and ranges
  - supervised_runtime::proxy_port_lists (pure CapabilitySet -> four lists)
  - execution_runtime::seccomp_proxy_fallback_required
affects: [124-07 (perturbation proofs)]
key-files:
  modified:
    - crates/nono-cli/src/exec_strategy.rs
    - crates/nono-cli/src/exec_strategy/supervisor_linux.rs
    - crates/nono-cli/src/supervised_runtime.rs
    - crates/nono-cli/src/execution_runtime.rs
key-decisions:
  - "is_loopback stays a mandatory conjunct in the connect arm; an open port never authorizes an external host"
  - "WSL2 branch in execution_runtime.rs untouched (diff confirms)"
  - "Stale test renamed test_supervisor_loop_proxy_only_v4_no_deadlock -> test_supervisor_loop_proxy_only_notify_no_deadlock"
requirements-completed: [UNIXP-03]
completed: 2026-10-18
---

# Phase 124 Plan 05: ProxyOnly seccomp check honours localhost open ports Summary

On native Linux, ProxyOnly now always runs the seccomp destination check (including Landlock V4+), and explicit `--open-port` ports and ranges are allowed for connect/sendto/sendmsg/sendmmsg (loopback only) and, for discrete ports, bind.

## Commits

| Task | Commit | Description |
|------|--------|-------------|
| 1 (RED) | 157ae3ee | new SupervisorConfig fields at all 9+1+1 Linux sites, stubs, tests |
| 2 | e07a37b7 | implementation, fallback forced on, stale test contract rewritten |

## RED list (Task 1, cross test, linux-gnu container)

5 failed on assertion: `proxy_only_allows_explicit_localhost_connect_port`, `proxy_only_allows_explicit_localhost_connect_range`, `execution_runtime::...proxy_fallback_required_for_proxy_only_on_native_linux`, `supervised_runtime::...proxy_port_lists_extend_bind_with_discrete_localhost_ports`, `...proxy_port_lists_fill_connect_fields`. Green at RED by design (existing behaviour or negative assertions): `proxy_only_denies_external_destination_for_open_port`, `proxy_only_keeps_proxy_port_allowed`, `proxy_only_allows_bind_on_discrete_localhost_port` (the decision fn already honours `proxy_bind_ports`; the D-21 union is exercised by the `proxy_port_lists` test), `proxy_fallback_not_required_on_wsl2`, `proxy_fallback_not_required_when_not_proxy_only`.

## GREEN evidence (container, `cross test -p nono-sandbox-cli --bin nono`)

- Selector `proxy_`: 110 passed, 0 failed (includes 5 `proxy_only_*` decision tests, 3 `proxy_fallback`, 2 `proxy_port_lists`, and the renamed `no_deadlock` test).
- Whole `exec_strategy::` module: 152 passed, 0 failed. Honest caveat: `reconnect_survival` skipped itself (PtyProxy::new could not write config under /.local/state in the container) and reports success-by-skip; isolated-subprocess tests report ok per launcher.
- Cross clippy `--workspace --all-targets --keep-going`, linux-gnu and apple-darwin (SDKROOT unset): only errors are the 3 baseline dead-code errors in `boundary_pointer_banner.rs` (`nono_bin`, `combined_output`, `POINTER_TEXT`); tail `could not compile nono-sandbox-cli (test "boundary_pointer_banner") due to 3 previous errors`.
- `cargo fmt --all -- --check` clean. Nothing was run on the Windows host beyond fmt.

## Deviations from Plan

- **Test rename (planned rewrite).** The stale test's body only runs a supervisor loop with no notify fd; it cannot assert a real fd is received, so the doc now states the honest contract (loop must not block on recv when no fd arrives) rather than faking a notify-fd path.
- **Dead-code at RED.** The RED commit's `seccomp_proxy_fallback_required` stub was unused outside tests; clippy was not run at the RED commit (only at the final tree).

## Not proven

No test runs a real Linux ProxyOnly child under the kernel seccomp notifier; evidence is decision-function unit tests. Perturbation proofs (remove `is_loopback` conjunct, remove range handling, revert fallback arm) are owned by plan 07 and were NOT run here. Self-Check is not security evidence.

## Known Stubs

None.

## Self-Check: PASSED

Commits 157ae3ee and e07a37b7 exist; STATE.md/ROADMAP.md untouched; `.planning/NONO_AGENT_RUNTIME_CHARTER_v0.1.md` left untracked; nothing pushed; no background jobs left running.
