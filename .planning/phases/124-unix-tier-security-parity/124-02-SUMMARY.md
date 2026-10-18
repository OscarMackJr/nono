---
phase: 124-unix-tier-security-parity
plan: 02
subsystem: sandbox-linux-seccomp
tags: [seccomp, arch-guard, x32, i386, socketcall, tcp-only-baseline, landlock-v4, UNIXP-03]
requires: []
provides:
  - sandbox::linux arch_guard module (ArchGuarded, prepend_seccomp_arch_guard, prepend_seccomp_arch_guard_vec)
  - set_mode_filter funnel (the only SYS_seccomp call; takes only &ArchGuarded)
  - build_seccomp_openat_notify_filter, build_seccomp_tcp_only_network_filter
  - static_network_baseline_filter + baseline_has_port_grants, wired in apply_with_abi_inner
affects: [124-07 (perturbation proofs for the guard, mismatch actions, x32 check, arch constants)]
tech-stack:
  added: []
  patterns: ["type-enforced guard (unguarded filter is a compile error)", "const-assert on guarded length", "source-scan completeness + single-funnel tests", "test-only BPF interpreter"]
key-files:
  created: []
  modified:
    - crates/nono/src/sandbox/linux.rs
key-decisions:
  - "Mismatch action per builder: block-network, tcp-only, af_unix_nogrant ERRNO(EPERM); proxy, af_unix ERRNO(EACCES); openat-notify ALLOW (D-17)"
  - "x32 bit check is unconditional on both architectures; unsupported arch is compile_error!, never a default"
  - "Proxy filter's socket-type logic NOT edited; TcpOnly stacks on top of it for ProxyOnly (D-21)"
  - "PreparedLandlockSandbox / StaticNetworkFilter::raw / *_raw NOT ported (D-12 SKIP)"
requirements-completed: [UNIXP-03]
duration: ~3h wall (dominated by cold cross builds)
completed: 2026-10-18
---

# Phase 124 Plan 02: Seccomp arch guard and TCP-only baseline Summary

Every fork seccomp filter now starts with an arch + x32 prologue, the compiler forces it (`set_mode_filter` takes only `&ArchGuarded`), and Landlock V4+ Blocked/ProxyOnly (and AllowAll with TCP grants) now also get a static BlockAll/TcpOnly seccomp baseline that closes UDP, raw and netlink sockets. Linux-only code; verified under `cross test` in the linux-gnu container, nothing ran on the Windows host.

## Commits

| Task | Commit | Description |
|------|--------|-------------|
| 1 (RED) | 68811467 | BPF interpreter, tests, stubs; removes `test_bpf_filter_instruction_count` |
| 2 | 0b9e7cb2 | arch_guard module, guard on all builders, `set_mode_filter` funnel, slot-test shift |
| 3 | 28b84015 | baseline selector + wiring in `apply_with_abi_inner`, SeccompOpts docs |

## RED list (Task 1, cross test, linux-gnu container)

- `arch_guard` selector: 5 tests ran; FAILED on assertion: `arch_guard_table_covers_every_builder` (block_network i386 socketcall), `arch_guard_x32_bit_gets_mismatch_action`, `arch_guard_native_syscalls_unchanged` (tcp-only stub). PASSED at RED by design: `arch_guard_aarch64_constants_are_pinned` (pins constants that already exist) and `arch_guard_builder_table_is_complete` (the table was already complete; it is a guard against future drift, it can only go red when a builder is added without a table row).
- `seccomp_syscall_only_inside_set_mode_filter`: FAILED ("found 6" SYS_seccomp sites).
- `tcp_only_baseline`: 4 ran, 3 FAILED (`denies_udp_and_raw`, `denies_io_uring_setup`, `denies_netlink_and_other_families`); `allows_tcp_streams_and_unix` PASSED at RED (the ALLOW-all stub trivially satisfies an allow-only test).
- `static_network_baseline_selection`: FAILED (stub returned None).

## GREEN evidence

All under `cross test -p nono-sandbox --lib --target x86_64-unknown-linux-gnu`:
- `sandbox::linux::tests::arch_guard`: 5 passed.
- `tcp_only_baseline`: 4 passed; `static_network_baseline_selection`: 1 passed; `seccomp_syscall_only`: 1 passed.
- Full `sandbox::linux::tests::` module: 110 passed, 0 failed, 0 ignored (final run after Task 3).
- After Task 2 the full module was 109 passed / 1 failed; the one failure was `static_network_baseline_selection`, the Task 3 test (expected).
- Acceptance greps: `ArchGuarded<` has well over 6 matches; `compile_error!` present for the unsupported-arch case; `PreparedLandlockSandbox|StaticNetworkFilter::raw` prints nothing; `evaluate_static_bpf_with_arch` present.

### Skipped / unproven runtime tests (honest accounting)

The three fork-based tests that install the real proxy filter (`install_seccomp_proxy_filter(false)` at ~5734, ~5911, ~6136) write a sentinel and report success-by-skip when seccomp installation fails. A skip is indistinguishable from a pass in the libtest output, so I cannot state from output whether they ran or skipped inside the container. They are NOT evidence for this plan. The evidence is the interpreter-based tests, which evaluate the exact filter bytes the kernel would receive but do not exercise the kernel. No test here proves a real i386 or x32 process is stopped; that needs a 32-bit host and is not claimed.

### Cross-target clippy (both with `--all-targets --keep-going`, SDKROOT unset)

- `cross clippy --workspace --all-targets --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: exit 101; only errors are the 3 documented `boundary_pointer_banner.rs` dead-code errors (`nono_bin` 38:4, `combined_output` 43:4, `POINTER_TEXT` 49:7). Tail: `error: could not compile nono-sandbox-cli (test "boundary_pointer_banner") due to 3 previous errors`.
- `cargo-zigbuild clippy --workspace --all-targets --target x86_64-apple-darwin -- ...`: identical, same 3 errors only. linux.rs is not compiled for darwin; this confirms nothing else drifted.
- `cargo fmt --all -- --check` clean before each commit.

## Differences from the plan / upstream

1. **Task boundary shift (Rule 3).** The real `build_seccomp_tcp_only_network_filter` landed in Task 2 (not Task 3). The Task 1 stub's one-instruction array cannot satisfy the new `const` length assertion (`M == N + 6`), so Task 2 could not compile with it, and `arch_guard_native_syscalls_unchanged` includes the tcp-only builder. Task 3 therefore contains only the selector, the wiring and docs. The const assertion firing on the stub (`prepend_seccomp_arch_guard::<1, 1>`) is incidental proof the length check works.
2. **TcpOnly semantics: no differences found.** The 23-instruction tail is ported from 291fdb2f verbatim (29 with guard). All plan cases agreed with upstream behaviour (AF_UNIX any type allowed, INET/INET6 only SOCK_STREAM with protocol 0 or IPPROTO_TCP, type flags masked, socketpair AF_UNIX only, io_uring_setup EPERM). One difference in structure only: upstream selects the baseline from a `TcpNetworkEnforcement::SeccompBaseline` opt-in (`SeccompOpts::network_baseline()`); this fork has no such enum (D-12 SKIP of the policy refactor), so the baseline is applied by default under the existing `network_fallback()` option whenever Landlock AccessNet is active, as D-21 requires, and `external_tcp()` installs nothing.
3. **Selector signature.** `static_network_baseline_filter(mode, handle_tcp, has_ports)` is pure as the plan specifies; `has_ports` comes from the new `baseline_has_port_grants(caps)` (localhost grants count only for restrictive modes, since Landlock ignores them under AllowAll).
4. **Funnel generics.** `set_mode_filter<T: AsRef<[SockFilterInsn]>>(&ArchGuarded<T>, c_uint) -> io::Result<i32>` covers array and Vec filters. `install_seccomp_notify_filter` now takes `&ArchGuarded<Vec<..>>`; public install signatures and `exec_strategy.rs` call sites are unchanged.
5. **`test_bpf_filter_instruction_count` deleted** as the plan directed; its replacement is `arch_guard_table_covers_every_builder`.

## Behaviour changes worth knowing

- On Landlock V4+, `--block-net` without ports now also installs the BlockAll seccomp filter (previously Landlock only, UDP open). Any `Blocked`+ports or `ProxyOnly` run now denies UDP, raw, netlink and `io_uring_setup()` with EPERM. AllowAll with TCP port grants also gets TcpOnly. Programs that rely on UDP/netlink/io_uring under those modes will break (same trade-off upstream accepted; DNS over UDP, `getaddrinfo` netlink use, and io_uring users are the likely casualties).
- Baseline install failure is a hard `SandboxInit` error naming the filter (T-124-02-06); there is no downgrade.
- The openat-notify filter ALLOWs on arch mismatch (D-17, T-124-02-05 accepted): a 32-bit process on an x86_64 kernel is not path-mediated by that filter and relies on Landlock alone.

## Deviations from Plan

None beyond item 1 above (Rule 3, task boundary shift). No auth gates.

## Known Stubs

None. (The Task 1 stubs were all replaced; `grep` for "stub" in linux.rs finds nothing from this plan.)

## Threat Flags

None. T-124-02-01..04 and -06 mitigated in code and interpreter-tested; -05 accepted per D-17. Perturbation proofs (remove a guard, flip a mismatch action, drop the x32 check, alter an arch constant) were NOT run here; plan 07 owns them.

## Self-Check: PASSED

linux.rs modifications verified present at commits 68811467, 0b9e7cb2, 28b84015; this SUMMARY present; STATE.md and ROADMAP.md untouched; `.planning/NONO_AGENT_RUNTIME_CHARTER_v0.1.md` left untracked; nothing pushed.
