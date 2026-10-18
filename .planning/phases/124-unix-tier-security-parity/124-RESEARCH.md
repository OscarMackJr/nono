# Phase 124: Unix-Tier Security Parity - Research

**Researched:** 2026-10-18
**Domain:** Seatbelt profile generation (macOS), seccomp-BPF filter construction (Linux), git-config trust for dynamic profile tokens (Unix), all in a Windows-first fork
**Confidence:** HIGH on symbol/line facts (all read from the tree this session); MEDIUM on Seatbelt `#"..."` quote-escape semantics (macOS-only runtime, cannot be exercised on this host)

<user_constraints>
## User Constraints (from CONTEXT.md, copied; mode was `--auto`, operator has not reviewed)

### Locked Decisions
- **D-01:** Phase 122 D-04 and Phase 123 D-01 process rules apply unchanged: every new test is RED on the pre-change fork and gets a perturbation proof; perturbation runs are sequential and nothing edits `crates/` while one runs; cfg-gated Unix code gets cross-target clippy on both targets (`cross` for linux-gnu, `cargo-zigbuild` for darwin with `SDKROOT` unset); every test selector must run at least one test (real package names `nono-sandbox`, `nono-sandbox-proxy`, `nono-sandbox-cli`, use `--bin nono`); `.planning/` text describes only the fork's behaviour; never run the `gsd-sdk` STATE/ROADMAP writers.
- **D-02:** A malformed security-relevant entry is a fatal error that names the entry.
- **D-03:** Disposition vocabulary ABSORB / ADAPTED / ALREADY PRESENT / ALREADY SAFE / SKIP / DEFER. Every row needs a symbol-level read. An ALREADY SAFE row gets a characterization test, recorded as the explicit RED exception.
- **D-04:** Plan by CLASS, not by finding. Assert the classification rule across mirror sites (e.g. both the policy.rs deny closure and protected_paths).
- **D-05:** Linux runtime tests run under `cross test` in the linux-gnu container (no `python3` there; tests needing python must be rewritten or flagged; a skipped test does not count as passing).
- **D-06:** macOS tests are compiled locally (`cargo-zigbuild clippy --all-targets`) but cannot run on this host. The UNIXP-01 integration test proves success criterion 1 only once it runs on macOS; its runtime result goes in 124-HUMAN-UAT.md as an outstanding check, NOT recorded as verified. Push hold (GHSA-9r8q) still applies. Perturbation proof for macOS-only rows is a unit test on generated Seatbelt profile text where the generator is a pure function; where it is not, the planner records the row as compile-only.
- **D-07:** UNIXP-01: absorb 301d2c20 + d34f7a28 in ONE plan, adapted. Add `emit_macos_deny_rules_for_path` (directory or not-yet-existing target gets `subpath` network-outbound deny; existing leaf gets `path` deny; leaf detection changes from `is_file()` to `!is_dir()`). Route the policy.rs deny closure (~775-797) and `protected_paths::emit_deny_rules_for_path` through it. Drop `#[allow(dead_code)]` once it has a caller. Keep the fork-only PROF-04 cross-platform no-op branch in `apply_deny_overrides`.
- **D-08:** Port `is_network_platform_rule` so network platform rules are emitted AFTER the network section. Deliberately changes the Phase 112 (8f84d454) ordering. Add a profile-text unit test pinning the new order; record in the disposition table.
- **D-09:** Port `emit_macos_socket_bypass_rules` and `socket_bypass_intersection`. Regex-escape with the fork's existing escaper, extended as needed; any new escaper must escape `"`.
- **D-10:** Rewrite upstream integration tests on the fork harness (`setup_isolated_home`, `run_nono`, `python3_available`); do not import `nono_test!`. Tighten the existing policy.rs:~2051 unit test to assert `subpath` versus `path`.
- **D-11:** Proxy socket deny at `proxy_runtime.rs:~641` stays an exact `path` rule (leaf socket). ALREADY SAFE with a characterization test.
- **D-12a:** Pre-compute the write-capable grants before any dynamic-token expansion: group grants plus the literal profile `fs.write` and `fs.allow` entries. `parse_paths_from_stdout` (and `dispatch_token` / `expand_dynamic_tokens`) receive this snapshot. Thread it through every caller in capability_ext.rs. Keep fork-only `unquote_origin_path`.
- **D-12b:** "Agent-writable" = under any Write or ReadWrite grant, compared on canonical paths by component, checked per symlink hop. Reuse the Phase 123 WR-04 writable-root helper in `hook_integrity.rs` if it fits cleanly; otherwise implement an equivalent and assert both sites agree (D-04). An origin that cannot be resolved counts as writable.
- **D-12c:** For 7cwr keep `git rev-parse` and add a post-resolution check: a `common-dir`, worktree or toplevel-parent result outside the workdir's own repository toplevel is dropped, unless `<common>/worktrees/*/gitdir` backlinks to the workdir. Clear `GIT_DIR`, `GIT_COMMON_DIR`, `GIT_WORK_TREE` and other `GIT_*` overrides from the spawned `git` env. Resolve `git` the way the fork resolves other broker binaries; if no helper exists, use the absolute PATH lookup from the supervisor's own environment and record it. Not porting `resolve_git_dir` / `verify_worktree_backlink` is ADAPTED.
- **D-12d:** A dropped value is logged at warn with token name and reason, NOT fatal.
- **D-12:** #1590 is ADAPTED: port only `seccomp_arch_guard`, arch constants and the TCP-only network baseline on the fork's `SeccompOpts`. SKIP `PreparedLandlockSandbox` staging and the `LinuxSandboxPolicy` refactor.
- **D-13:** #1636 ABSORBED with D-12's arch guard. Every fork seccomp filter starts with the arch check, i386 `socketcall` handled, compat ABI allowed where upstream allows it. Each filter builder gets a test that a foreign-arch `seccomp_data` is killed or denied, asserted across ALL builders (D-04).
- **D-13b:** #1631 ADAPTED: ProxyOnly seccomp destination check always runs (the `else if needs_proxy` arm); the fork's WSL2 branch is untouched.
- **D-13c:** #2042 ABSORBED with explicit plumbing: add `proxy_connect_ports` and `proxy_connect_port_ranges` to the Unix `SupervisorConfig`, mirroring `proxy_bind_ports`; populate in supervised_runtime.rs; `decide_network_notification` honours them.
- **D-13d:** #1539 ABSORBED: group-sourced keychain caps no longer bypass the deny (`is_user_intent`); a directory grant covering a keychain DB counts.
- **D-14:** #1637 ABSORBED, small: hex-suffix temp regex, `file-read-metadata`, `"` escaping in `regex_escape_path`.
- **D-14b:** #1657 ABSORBED for the policy.rs unlink-of-atomic-temp half only, if the D-09 escaper is present. `prepare_claude_json_redirect` half SKIPPED.
- **D-15:** #1876 DEFERRED (bindings/c FFI). If any plan touches `bindings/c`, it must rebuild both bindings.

### Claude's Discretion
- Wave layout and plan count (constraint: UNIXP-01 is one plan; the #1590 + #1636 arch guard is one plan).
- Whether macOS profile-text unit tests sit in policy.rs or macos.rs.
- Disposition doc filename (suggested `124-UNIXP03-DISPOSITIONS.md`, 122 NETH05 table format).

### Deferred Ideas (OUT OF SCOPE)
- #1876 DNS opt-out; the `PreparedLandlockSandbox` raw/prepared staging and `LinuxSandboxPolicy` refactor; the #1657 `prepare_claude_json_redirect` half; upstream's `resolve_git_dir` / `verify_worktree_backlink` (#1780); `sanitize_broker_path_for_binary` if the fork has no equivalent (D-12c records the interim lookup).
</user_constraints>

<phase_requirements>
## Phase Requirements

| ID | Description | Research Support |
|----|-------------|------------------|
| UNIXP-01 | macOS `filesystem.deny` on a directory blocks Unix-socket connects beneath it, proven by an integration test | Sections "UNIXP-01" and Pitfalls 1-3; fork gap confirmed at policy.rs:775-797; ordering change at macos.rs:746-754 |
| UNIXP-02 | `@git:hooks-path` / `config-files` / `common-dir` values from an agent-writable origin are dropped | Section "UNIXP-02"; reusable helper `hook_integrity::HookWriteScope`; caller map; git-spawn findings |
| UNIXP-03 | Seatbelt/seccomp parity set absorbed with per-PR disposition; both cross-target clippy gates pass | Section "UNIXP-03"; builder inventory; per-PR symbol confirmation |
</phase_requirements>

## Summary

All CONTEXT scout claims were re-read at symbol level. Most hold; the corrections that matter for planning are: (1) `protected_paths::emit_protected_root_deny_rules` has **zero callers anywhere** (the fork never wired it), so routing `emit_deny_rules_for_path` through the new function does not make macOS protected-root socket denial live; (2) the fork has a **fifth seccomp builder that upstream does not have** (`build_seccomp_af_unix_nogrant_filter`) which a mechanical upstream port would miss; (3) D-13's "every builder kills/denies foreign arch" is wrong for the openat-notify filter, where upstream deliberately returns ALLOW; (4) D-12a's literal-only snapshot misses write grants that come from token expansion itself (`@git:toplevel-parent` in `fs.write` can make `$HOME/.gitconfig` agent-writable); (5) the fail-closed "unresolvable origin = writable" rule will turn ~8 existing `parse_paths_from_stdout` tests that use fake `/home/u/...` origins RED, so they must move to real temp files; (6) there is no Unix absolute-path binary resolver in the fork, only `which::which` (used at exec_strategy.rs:151) and a Windows-only broker locator.

The BPF/arch-guard work is Linux-only (`mod linux` is `#[cfg(target_os = "linux")]`, builders use `libc::SYS_*`), so it cannot be tested on the Windows host at all; the unit tests are pure data and run in the `cross test` linux-gnu container with no python. UNIXP-02 is the opposite: `dynamic_tokens.rs` compiles and tests on Windows (32 tests ran green this session), so it carries the most locally-provable evidence.

**Primary recommendation:** Plan four class-oriented plans: (A) UNIXP-01 macOS deny/bypass/ordering/escaper unification; (B) seccomp arch guard + TCP-only baseline across all five builders with a per-builder mismatch-action table; (C) UNIXP-02 write-scope-gated git tokens with a fixed-point snapshot and hardened git spawn; (D) remaining UNIXP-03 (#1539, #1631, #2042, #1637, #1657 half) plus the disposition doc. Make every Windows-testable seam a pure function with no `cfg(target_os)` attribute (use `cfg!()` like the fork already does) so tests run on this host.

## Project Constraints (from CLAUDE.md)

- Security non-negotiable: fail secure, never silently degrade; path component comparison only (never string `starts_with`); canonicalize at the enforcement boundary; escape and validate all data used in Seatbelt profile generation.
- No `.unwrap()`/`.expect()` outside `#[cfg(test)]` (`clippy::unwrap_used` is `-D`); errors via `NonoError` and `?`; no `#[allow(dead_code)]` laziness.
- Cross-target clippy MUST for any commit touching cfg-gated Unix code: `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` and `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (direct binary, `SDKROOT` unset). Windows-host `cargo check`/`clippy` is NOT a substitute. Runbook: `.planning/templates/cross-target-verify-checklist.md`.
- Tests that touch `HOME`/`TMPDIR`/`XDG_*` must save/restore env (this matters for any macOS keychain test that reads `HOME`).
- `make` is not installed here; use cargo directly. Fmt check must pass (`cargo fmt --all -- --check`), not just clippy.
- All commits need DCO sign-off (`Signed-off-by: Oscar Mack Jr <oscar.mack.jr@gmail.com>`).
- Library stays policy-free; macOS deny policy lives in nono-cli (policy.rs), the generic Seatbelt emitter in `crates/nono/src/sandbox/macos.rs`.
- Linux Landlock cannot express deny-within-allow; `deny.access`/`deny.unlink` are macOS-only.

## Architectural Responsibility Map

| Capability | Primary Tier | Secondary Tier | Rationale |
|------------|-------------|----------------|-----------|
| Directory-deny socket rule text (`emit_macos_deny_rules_for_path`) | nono-cli `policy.rs` (policy) | `protected_paths.rs` | Deny policy is CLI-owned; lib only emits what is in `CapabilitySet` |
| Platform-rule ordering relative to network section | nono lib `sandbox/macos.rs` | — | `generate_profile` owns emission order |
| Seatbelt regex escaping | nono lib `macos.rs` + CLI `capability_ext.rs`/`policy.rs` | — | Three mirror sites today; must share one corpus |
| Keychain deny gating (#1539) | nono lib (`has_explicit_keychain_db_access`) + CLI (`apply_macos_keychain_db_exception`) | — | Two mirror sites, both need `is_user_intent` |
| seccomp filter construction + arch guard | nono lib `sandbox/linux.rs` | — | All five builders live there |
| ProxyOnly seccomp enablement (#1631) | nono-cli `execution_runtime.rs` | lib | CLI decides `seccomp_proxy_fallback` |
| Proxy-fallback port decisions (#2042) | nono-cli `exec_strategy/supervisor_linux.rs` | `supervised_runtime.rs` | Supervisor decides; runtime plumbs ports |
| `@git:` token trust and write-scope gating | nono-cli `dynamic_tokens.rs` + `capability_ext.rs` | `hook_integrity.rs` | Profile-expansion policy is CLI-owned |

## Standard Stack

No new crates. Everything is existing workspace code.

### Core (existing, verified in tree)
| Library | Version | Purpose | Why Standard |
|---------|---------|---------|--------------|
| `libc` | workspace | `SYS_*`, `AF_*`, `EPERM/EACCES` for BPF constants | Already used by every builder in linux.rs |
| `which` | `"8"` (nono-cli/Cargo.toml:60) | Absolute PATH lookup for `git` | Already used at exec_strategy.rs:151; only resolver precedent on Unix |
| `tempfile` | workspace | Real-file fixtures for write-scope tests | Used across the CLI test suite |
| `nono::CapabilitySet`, `AccessMode`, `CapabilitySource::is_user_intent` | in tree | grant model | capability.rs:32, :65 |

### Alternatives Considered
| Instead of | Could Use | Tradeoff |
|------------|-----------|----------|
| Hand-built BPF vectors | `seccompiler`/`libseccomp` crate | New dependency in a security core; upstream also hand-builds; rejected |
| Port upstream `caps_grant` verbatim | Reuse `HookWriteScope` | Upstream `caps_grant` does lexical `starts_with` on `cap.resolved` with no symlink or canonicalization handling; `HookWriteScope` is strictly stronger and already audited in Phase 123 |
| Port `resolve_git_dir`/`verify_worktree_backlink` | `git rev-parse` + post-check | Locked D-12c (ADAPTED) |

**Installation:** none. **Version verification:** N/A (no packages added).

## Package Legitimacy Audit

No external packages are installed or recommended by this phase. `which = "8"` is already a dependency of nono-cli. slopcheck not run (nothing to check).

**Packages removed due to slopcheck [SLOP] verdict:** none. **Packages flagged [SUS]:** none.

## Architecture Patterns

### System Architecture Diagram

```
UNIXP-01 (macOS)                         
profile.filesystem.deny / policy group ──► add_deny_access_rules (policy.rs:723)
                                              │ for path, canonical, parent_resolved
                                              ▼
                                   emit_macos_deny_rules_for_path  (NEW, shared)
                                     leaf = exists && !is_dir
                                     file rules: literal|subpath ; net rule: path|subpath
                                              │ caps.add_platform_rule(...)
 --bypass-protection ► apply_deny_overrides ──┤ + emit_macos_socket_bypass_rules (NEW)
 proxy_runtime SPIFFE deny (exact path) ──────┤   (user-intent UnixSocketCapability ∩ bypass)
 protected_paths (dead chain today) ──────────┘
                                              ▼
                        macos.rs generate_profile (:506)
   fs allows ─► write allows ─► NON-network platform rules ─► network section
   (deny network*, MDNS, unix-socket grants, localhost/proxy) ─► NETWORK platform rules (NEW position)
                                              ▼
                                    sandbox_init(profile)

UNIXP-03 Linux
 CapabilitySet ─► apply_with_abi_inner (linux.rs:758) ─► Landlock restrict_self
        ├─ ABI lacks AccessNet: BlockAll fallback ─► install_seccomp_block_network ─┐
        ├─ ABI has AccessNet + handle_tcp: NEW TcpOnly/BlockAll static baseline ─────┤ all pass through
        └─ CLI post-fork: proxy notify filter, AF_UNIX notify filter, nogrant filter,│ prepend_arch_guard
           openat notify filter ──────────────────────────────────────────────────────┘ (mismatch action per builder)
 execution_runtime (:442) seccomp_proxy_fallback ──► SupervisorConfig ──► decide_network_notification

UNIXP-02 (Unix arm only)
 profile fs lists ─► expand_dynamic_tokens(entries, workdir, WRITE_SNAPSHOT)
      └─ git config --list --show-origin ─► parse_paths_from_stdout(stdout, scope)
            drop value if origin file is under any write root (HookWriteScope, per symlink hop)
      └─ git rev-parse (common-dir/worktree/toplevel[-parent]) ─► post-resolution repo-membership check
      git spawned: absolute path (which), GIT_* overrides cleared, cwd = resolved toplevel
```

### Pattern 1: One classification rule, asserted across mirrors (D-04)
Three rules must each have ONE definition asserted at every mirror:
1. Leaf rule: `exists && !is_dir()` (UNIXP-01). Mirrors: the policy.rs closure (replaced), `protected_paths`, `apply_deny_overrides`'s `is_file` (policy.rs:~1031 uses `op.exists() && op.is_file()` and upstream changed the earlier `is_file` to `!is_dir()` at the same time), proxy_runtime SPIFFE deny (intentionally exact).
2. Seatbelt regex escaping (UNIXP-01/03): mirrors are `macos.rs::regex_escape_path_for_seatbelt` (escapes `"`), `capability_ext.rs::regex_escape_path` (:464, macOS-cfg, does NOT escape `"`), and the new `policy.rs::escape_seatbelt_regex_path`. One shared test corpus (quote, backslash, `)` `(`, `#`, newline) run against all three.
3. Arch-mismatch action (UNIXP-03): a table of builder to action (see below), asserted by one test that enumerates all builders.

### Pattern 2: Testable seam without `cfg(target_os)` attributes
The fork already uses `cfg!(target_os = "macos")` for runtime-gated branches (policy.rs:772, :1066). Define new pure rule-emitters (`emit_macos_deny_rules_for_path`, `emit_macos_socket_bypass_rules`, `escape_seatbelt_regex_path`, `is_network_platform_rule`) WITHOUT `#[cfg(target_os)]`, reference them from a `cfg!()` branch so they are not dead code, and unit-test them on the Windows host. Upstream gated them `#[cfg(target_os = "macos")]`, which would make them compile-only here. `UnixSocketCapability`, `SocketScope`, `covers()` are cross-platform (capability.rs:247, :297, :498, no cfg).

### Anti-Patterns to Avoid
- **Mechanical upstream port of the builders:** upstream has openat-notify, block-network, tcp-only, proxy, af_unix. The fork also has `af_unix_nogrant`. Port by enumerating the fork's own `SockFprog`/`SECCOMP_SET_MODE_FILTER` sites (grep result: only `linux.rs` in the whole workspace), not upstream's list.
- **Testing a filter by re-typing it:** the fork's `test_bpf_filter_instruction_count` (linux.rs:4057) rebuilds the openat filter inline and asserts `.len() == 5`; it never calls a builder and would stay green if the real filter lost its guard. Replace it.
- **Fixture paths that do not exist:** with fail-closed writability, `/home/u/.gitconfig` fixtures become "unresolvable = writable".

## Don't Hand-Roll

| Problem | Don't Build | Use Instead | Why |
|---------|-------------|-------------|-----|
| "Is this path agent-writable, symlink-hop aware, fail closed" | New canonicalize+starts_with | `hook_integrity::HookWriteScope::from_capabilities` + `pin_requirement` | Already per-hop, component-wise, case-insensitive on Windows, returns `Undetermined` on any failure (D-12b exactly) |
| Resolving `git` to an absolute path | `Command::new("git")` bare name | `which::which_in` against supervisor PATH, reject relative result | Rust on Unix resolves a bare name via execvp after chdir to the agent-controlled toplevel; an empty/relative PATH entry then searches that directory |
| Seatbelt string/regex escaping | Another ad-hoc loop | Extend the one shared escaper + shared corpus | Three divergent copies already; `"` was missing from one |
| BPF interpretation for tests | Real kernel run | Port the small `evaluate_static_bpf_with_arch` interpreter from 291fdb2f (test-only) | Runs on any Linux container, no seccomp privilege needed |

## Code Examples

### Arch-guard mismatch-action table (derived from 5be192ad; reconcile D-13)
```
builder (fork symbol, linux.rs)               mismatch action          why
install_seccomp_notify inline filter (:1737)  SECCOMP_RET_ALLOW        expands access only; denying breaks 32-bit under elevation (upstream 5be192ad)
build_seccomp_block_network_filter (:1848)    ERRNO(EPERM)             denying
TCP-only baseline filter (NEW)                ERRNO(EPERM)             denying
build_seccomp_proxy_filter (:2493)            ERRNO(EACCES)            mediating; i386 socketcall unreachable by BPF
build_seccomp_af_unix_filter (:2729)          ERRNO(EACCES)            mediating
build_seccomp_af_unix_nogrant_filter (:2847)  ERRNO(EPERM)  FORK-ONLY   denying sendto/sendmsg/sendmmsg; i386 would fall through to ALLOW today
```
Source: `git show 5be192ad -- crates/nono/src/sandbox/linux.rs` [VERIFIED: local git]. The 6-instruction guard is: `ld [arch]; jeq NATIVE_AUDIT_ARCH ->skip; ret MISMATCH; ld [nr]; jset X32_SYSCALL_BIT; ret MISMATCH` with `X32_SYSCALL_BIT = 0x4000_0000`, `NATIVE_AUDIT_ARCH = 0xc000_003e` (x86_64) / `0xc000_00b7` (aarch64), `SECCOMP_DATA_ARCH_OFFSET = 4`, plus `BPF_JSET = 0x40`. Jump offsets are relative so tails need no edit; the only breakage is every test that indexes `filter[n]` (shift by 6) and the `len()` asserts.

### Fixed-point write snapshot (recommendation for D-12a)
```rust
// Sketch, nono-cli. Monotone growth => terminates; cap at 4 iterations, then fail secure.
let mut roots = WriteRoots::from_caps_and_literals(&caps, workdir, &fs_literals, args); // groups + workdir + literal lists + CLI grants
loop {
    let expanded = expand_all_lists(&profile, workdir, &roots)?;     // tokens dropped per current roots
    let next = roots.union(write_capable_paths(&expanded));          // allow/write/allow_file/write_file outputs
    if next == roots { break expanded }
    roots = next;
}
```

## Runtime State Inventory

Not a rename/refactor phase. None applicable (no stored data, service config, OS registrations, secrets or artifacts carry a renamed string). One adjacent note: macOS Seatbelt profiles are generated per run and not persisted, so the D-08 ordering change leaves no state to migrate.

## Findings by Requirement

### UNIXP-01 (macOS directory deny)

**Symbol confirmations (fork, this session):**
- Gap confirmed. policy.rs `add_deny_access_rules` is at :723; the closure `let emit_deny_rules` is at :775; it uses `p.exists() && p.is_file()` (:777) and emits `(deny network-outbound (path ...))` at :795 with the root-cause comment at :789-794 ("Use (path ...) not (subpath ...)"). The doc comment at :710 also says `(path ...)`; update it too.
- `protected_paths.rs:222-231` (`emit_deny_rules_for_path`, `#[allow(dead_code)]`) emits NO `network-outbound` rule at all today (only metadata-allow, read-deny, write-deny), always uses `subpath`, and is reached only from `emit_protected_root_deny_rules` (:200), which is itself `#[allow(dead_code)]` with doc "Upstream-only as of Plan 34-04: the fork does not yet wire callers". `grep` over `crates/` finds no caller. **Correction to D-07/code_context:** the chain stays dead at runtime after the port; only the leaf function becomes "called" (and rustc treats callees of `allow(dead_code)` fns as live). The success criterion is not weakened because the live path is `add_deny_access_rules`, but the plan must say so, must keep the `allow(dead_code)` on `emit_protected_root_deny_rules`, and must not claim protected roots now block sockets. Whether to wire it is an operator question (see Open Questions).
- `apply_deny_overrides` is at :917, `is_file = canonical.is_file()` is the pre-d34f7a28 form; the PROF-04 no-op branch (:1000-ish, "bypass_protection ... has no matching grant AND no matching deny on this platform") must be kept. The grant check at ~:955-975 is fs-capabilities only; upstream d34f7a28 did NOT change that loop (only the error text), so a Unix-socket grant still needs its implied fs grant, which the fork's CLI sugar already registers (capability_ext.rs, `unix_socket*` loops at ~:848-1010).
- `macos.rs` platform-rule loop is at :746-754 (not :751 as the loop header alone), network section :756-836, `emit_unix_socket_rules` ~:379, `regex_escape_path_for_seatbelt` :339 (already escapes `"`), keychain predicate `has_explicit_keychain_db_access` :252-282 [VERIFIED: read].
- `policy.rs::escape_seatbelt_regex_path` does not exist in the fork; upstream defines it at d34f7a28:policy.rs:599 as a private fn (escapes metachars with backslash and `"` as `\"`).

**Existing tests that assert the current order:** none that a network-rule move can break. `test_generate_profile_with_platform_rules` (macos.rs:1023), `..._after_writes` (:1047), `test_platform_rules_after_write_allows` (:2025), `..._extensions_before_platform_deny_rules` (:1180) all use `(deny file-write-unlink)` or file rules, which `is_network_platform_rule` classifies as non-network and keeps in place. The comment in :1023 test ("must appear before network rules") is about a non-network rule and stays true. No fork test currently pins a *network* platform rule's position, so D-08 needs a NEW test; it cannot be RED-by-existing-test. The upstream test (`test_generate_profile_socket_deny_and_bypass_follow_socket_grant`, d34f7a28) is portable as is (`block_network()` + `add_unix_socket` + two `add_platform_rule`) and asserts grant < deny < bypass.
- All of `macos.rs` is `#[cfg(target_os = "macos")]` (mod.rs:16), so `generate_profile` order tests are macOS-runtime only. Mitigation to keep a Windows-runnable proof: put `is_network_platform_rule` (and a `partition_platform_rules` helper) in a module compiled everywhere (e.g. `capability.rs` or a tiny non-cfg `sandbox/platform_rules.rs`) and unit-test the partition there; pin the emit order with a source-scan class test (precedent: Phase 123 source-scan tests) plus the macOS-only profile-text test (compile-only here, HUMAN-UAT for runtime).
- Behavior side effect to record in the disposition row: after D-08 the proxy_runtime SPIFFE `(deny network-outbound (path ...))` (:641) and any other `(deny network` platform rule now land after the unix-socket allows, which is the correct direction (previously a later same-specificity allow could win).

**Mirror sites for the leaf rule (assert across all, D-04):** policy.rs closure (replaced), `protected_paths`, `apply_deny_overrides` filter selection (:1031), `apply_unlink_overrides`/`add_atomic_write_rule` use `cap.is_file` (capability flag, not stat; not the same rule, leave alone), proxy_runtime SPIFFE (intentionally exact).

**Integration test:** `crates/nono-cli/tests/socket_access_run.rs` is `#![cfg(any(linux, macos))]`; fork harness at :22-63; existing exact-socket test `filesystem_deny_blocks_unix_socket_connect_on_macos` at :196 [VERIFIED]. Port upstream `filesystem_directory_deny_blocks_nested_unix_socket_connect_on_macos` (301d2c20) and the bypass test (d34f7a28) rewritten onto `setup_isolated_home`/`run_nono`/`python3_available`. Note the harness' `python3_available` shells `python3`: the Linux container has none (skips), and the Windows host's `python3` is a Store stub, but this file is not compiled on Windows anyway. The test is macOS-only and runtime-unverifiable here (D-06).

### UNIXP-02 (`@git:` agent-writable origins)

**Symbol confirmations (dynamic_tokens.rs):** `git_toplevel` :80ish (`Command::new("git")` at :84), `read_files`/`read_hooks_path`/`read_common_dir`/`read_main_worktree`/`read_toplevel`/`read_toplevel_parent`, `run` (config list) :292, `unquote_origin_path` :318, `parse_paths_from_stdout` :349 (trusted scopes `global`,`system` only; local/worktree already dropped), `dispatch_token` :422, `expand_dynamic_tokens` ~:441. Six `Command::new("git")` production sites: :84, :204, :249, :292 (+ nothing else) [VERIFIED by grep]. Upstream's patch (1a089f84) is exactly: add `outer_caps` to `parse_paths_from_stdout`, `continue` before the FILE/DIR/include classification when the **origin file** is covered by a Write cap; the origin file itself is still recorded in `files`. It also changes the scheme: only the VALUES (hooksPath, attributesFile, excludesFile, commit.template, include/includeIf targets) are dropped, never the origin path.

**Real attack the literal-only snapshot misses (flag against D-12a):** `@git:toplevel-parent` or `@git:worktree` placed in `fs.write` expands to a write grant on a parent directory. A repo at `~/proj` gives `toplevel-parent = ~`, making `~/.gitconfig` agent-writable, and the same profile's `@git:hooks-path` then trusts a value from that file. A snapshot of "groups + literal fs.write/fs.allow" does not contain that grant, so the drop would not fire. Recommended (still within D-12a's intent): snapshot = groups + workdir + literal entries of all write-capable lists (`allow`, `write`, `allow_file`, `write_file`, `policy.add_allow_readwrite`, `policy.add_allow_write`) + CLI grants (`args` write flags, applied later at capability_ext.rs:~1018 `add_cli_overrides`) + outputs of the NON-config tokens (`toplevel`, `toplevel-parent`, `worktree`, `common-dir`, which do not depend on the snapshot) in those lists, then iterate config-derived tokens to a bounded fixed point. This is planner-recommended, not a locked decision change; D-12a stands as the baseline and this strengthens it.

**Caller map (capability_ext.rs, line numbers verified):** `from_profile` (:~688) calls `expand_dynamic_tokens` at :716 (`fs.allow`), :733 (`read`), :767 (`write`), :784 (`allow_file`), :800 (`read_file`), :813 (`write_file`), :1035 (`policy.add_deny_access`), :1136 (`policy.bypass_protection`). `from_args` (CLI) does not expand tokens. The non-Unix stub is at :26. The snapshot must be computed ONCE at the top of `from_profile`, after `resolve_groups` (group grants are in `caps` by then) and BEFORE :716, from `workdir`, `profile.filesystem`, `profile.policy`, and `args`. Note `read` and `read_file` and the two token lists at :1035/:1136 are not write-capable, but the drop rule applies to all of them (the attack is trusting a value, whichever list it lands in). For `bypass_protection` (:1136) a trusted-looking value from a writable origin would punch a deny hole, so dropping there is the safer direction; for `add_deny_access` (:1035) dropping a value REMOVES a deny, i.e. is fail-open for that list. Planner decision needed (Open Question 3); recommended: for deny lists, do not drop but still warn (denying extra is safe).

**Reusability of `hook_integrity.rs` (decision: reuse):** `HookWriteScope::from_capabilities(workdir, &caps)` (:64) builds roots from `workdir` + every Write/ReadWrite cap (`resolved` and `original`); `pin_requirement(&Path)` (:87) returns `NotRequired | UnderWritableRoot | Undetermined(String)` using `resolution_trail` (:160), which checks every directory entry and every symlink hop component-wise and returns `Undetermined` on any failure. That is D-12b verbatim. Gaps to close when reusing: (a) `from_roots` is `#[cfg(test)]` (:78) and the type has no way to add roots from a literal path list; add a non-test constructor (`from_roots` made `pub(crate)`, plus an `extend` for the fixed-point loop); (b) the type is named/documented for session hooks, so consider a neutral alias or doc note rather than a copy; (c) `resolution_trail` requires an ABSOLUTE, EXISTING path. Origins from `--show-origin` exist, but `file:` origins can in principle be relative (when `GIT_CONFIG_*` env or relative `include.path` is involved) and are then `Undetermined` = treated writable = dropped, which is fail-closed and fine; (d) the module is `mod hook_integrity;` unconditionally (main.rs:44) and builds on Windows, so tests run on this host.

**Existing-test fallout to plan for:** `parse_paths_from_stdout_extracts_config_file_paths_into_files` (:535), `..._dedupes_repeated_file_origins` (:550), `..._drops_local_and_worktree_scopes` (:578), `..._extracts_include_and_includeif_targets` (:599), `..._routes_hooks_path_to_dirs` (:684), `..._extracts_path_valued_keys` (:858) and similar use origins like `/home/u/.gitconfig`. On Windows `/home/u/...` is not even `is_absolute()`, and on any host a non-existent file makes `resolution_trail` return Err, which D-12b says is writable, so these tests flip RED once the gate exists. Required: add a `WriteScope`/predicate parameter and rewrite these fixtures to real tempdir files (or inject a stub predicate for pure-parse tests, with at least one real-file test per drop/keep). Windows-host caveat: git's `--show-origin` quotes backslash paths; `unquote_origin_path` (fork-only) already handles that.

**git resolution and spawn (answers the explicit question):**
- `git` is spawned as bare `Command::new("git")` with inherited env and `current_dir(<agent-controlled toplevel>)`. There is NO helper. The fork's `Broker`-binary resolution is Windows-only (`NonoError::BrokerNotFound`, sibling-of-exe lookup; `agent_daemon/launch.rs:2322 resolve_exe_path` is `SearchPathW`-based, Windows). Upstream's `nono::sanitize_broker_path_for_binary` (broker_path.rs, 1a089f84) does not exist in the fork. Unix precedent: `which::which(program)` in `exec_strategy.rs:151`.
- Recommended interim (matches D-12c): resolve once with `which::which_in("git", supervisor_PATH, "/")`-style lookup using the supervisor's own PATH, **filtered to absolute entries only** (drop empty/relative entries, the real hole: Rust's Unix spawn does execvp after chdir, so an empty or `.` PATH entry searches the agent-controlled toplevel), reject a non-absolute result, then `Command::new(abs)`. Better, add a PATH-writability filter using the `HookWriteScope` (drop PATH dirs under a write root), which is the in-fork analogue of `sanitize_broker_path_for_binary`; record the simpler form as ADAPTED if only the absolute-entries filter ships.
- Env scrub: `env_remove` for `GIT_DIR`, `GIT_COMMON_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`, `GIT_ALTERNATE_OBJECT_DIRECTORIES`, `GIT_CEILING_DIRECTORIES`, `GIT_DISCOVERY_ACROSS_FILESYSTEM`, `GIT_CONFIG`, `GIT_CONFIG_COUNT`/`KEY_n`/`VALUE_n`, `GIT_CONFIG_PARAMETERS`, `GIT_CONFIG_SYSTEM`, `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_NOSYSTEM`, `GIT_EXEC_PATH`, `GIT_SSH*`, `GIT_ASKPASS`, `GIT_PAGER`. Careful: the test seam `read_paths_with_global` sets `GIT_CONFIG_GLOBAL`/`GIT_CONFIG_SYSTEM` explicitly (dynamic_tokens.rs:292-300); the scrub must run BEFORE those `.env()` calls. A wholesale prefix scrub of `GIT_*` is simplest and fail-safe. [ASSUMED: the exact variable list; confirm against `git help git` ENVIRONMENT VARIABLES during planning.]

**7cwr post-resolution check (D-12c) detail:** after `git rev-parse --git-common-dir` / `--show-toplevel`, canonicalize the result and require it to be within the canonical `git rev-parse --show-toplevel` of `workdir`'s own repo, else only when `<common>/worktrees/*/gitdir` contains a backlink to the workdir's `.git`. Because `rev-parse` itself follows the planted `.git` file's `gitdir:`, the toplevel and common-dir are both attacker-influenced; the check must compare against something not derived from the same pointer: the canonical workdir. Relative `.git` output (regular repo) is resolved against the cwd, which is the toplevel. Dropped values: `warn!` with token + reason (D-12d). Pure function over (workdir, resolved) so it is unit-testable on Windows.

### UNIXP-03 (seccomp/Seatbelt parity)

**Per-PR symbol-level disposition (fork status verified this session):**
| PR / commit | Fork status (symbols grepped) | Disposition |
|---|---|---|
| #1539 503d58f1 | `macos.rs:252 has_explicit_keychain_db_access` has no `is_user_intent` filter and only exact-file match; `policy.rs:835 apply_macos_keychain_db_exception` filters `cap.is_file` only (no `is_user_intent`) | ABSORB (both mirror sites). Two existing fork tests use `CapabilitySource::Profile` and stay green. macOS-only runtime (generate_profile). Policy half is guarded by `cfg!(macos)` early return (policy.rs:836) so also not runnable on Windows; extract the pure predicate (`is_keychain_db_covering(cap)`) to get a host-runnable test |
| #1590 291fdb2f | No `seccomp_arch_guard`, `NATIVE_AUDIT_ARCH`, `X32_SYSCALL_BIT`, `BPF_JSET`, `BPF_ALU`, `SECCOMP_DATA_ARCH_OFFSET`, `tcp_only` filter in linux.rs. UDP is NOT blocked under Landlock V4+ with `Blocked`/`ProxyOnly` (seccomp only installed when ABI lacks AccessNet: linux.rs:~828-868) | ADAPTED as D-12. Minimal scope below |
| #1636 5be192ad | Depends on #1590's guard; no `arch_guard` mod, no `ArchGuarded` wrapper | ABSORB together; mismatch-action table above |
| #1631 2a003043 | execution_runtime.rs:~442-470: `else if needs_proxy { !detect_abi().has_network() }`; no `sandbox_policy` flag exists in the fork (`grep sandbox_policy` = 0) | ADAPTED: change only that arm to `true`; the `no_seccomp_fallback` hunk has nothing to attach to (no `LinuxSandboxPolicy`), but `SeccompOpts::external_tcp()` is library-only and CLI never calls it, so no regression |
| #2042 32c89336 | upstream path is `exec_strategy/supervisor_linux.rs` (fork has the same path); fork `SupervisorConfig` (exec_strategy.rs:391) has `proxy_bind_ports`, `proxy_bind_port_ranges`, no `caps`, no connect ports; `decide_network_notification` at supervisor_linux.rs:~678, connect arm compares only `proxy_port` | ABSORB with D-13c plumbing; see below |
| #1637 5f0b95a0 | `capability_ext.rs:464 regex_escape_path` lacks `"`; atomic-write rule is `[0-9]+\.[0-9]+$` and writes only `file-write*`; upstream also added `add_atomic_write_rule` calls on 4 more file-grant sites (CLI `read-write file` / `write file` in `from_args` and `add_cli_overrides`) | ABSORB incl. the 4 added call sites |
| #1657 36243aa5 | `apply_unlink_overrides` (policy.rs:1066-1104) has no atomic-temp unlink regex | ABSORB the unlink half only; depends on `escape_seatbelt_regex_path` from UNIXP-01 plan (wave order: UNIXP-01 before this) |
| #1876 c5f496e9 | bindings/c | DEFER (D-15) |

**Minimal #1590 port (answering the explicit ask):**
1. Constants next to the BPF block (linux.rs:1601-1611): `BPF_JSET: u16 = 0x40`, `BPF_ALU`, `BPF_AND` (only if the TCP-only filter is ported: it ANDs `SOCK_TYPE_MASK` into arg1), `SECCOMP_DATA_ARCH_OFFSET = 4`, `SECCOMP_DATA_ARG1_OFFSET = 24`, `ARG2 = 32`, `X32_SYSCALL_BIT`, per-arch `NATIVE_AUDIT_ARCH` under `#[cfg(target_arch = "x86_64"|"aarch64")]` (the fork supports both, see `SYS_OPENAT` cfgs at :1614-1623; any other arch must fail to compile or fail closed, never default).
2. `mod arch_guard` with `ArchGuarded<T>`, `prepend_seccomp_arch_guard::<N, M>` (const-assert `M == N + 6`) and `_vec`, copied from 5be192ad; `install_seccomp_block_network`, `install_seccomp_notify`, `install_seccomp_notify_filter` (:2948), `install_seccomp_af_unix_nogrant_filter` (:2909) and `PreparedSeccompNotifyFilter`-equivalents take `&ArchGuarded<_>` (or `.as_slice()`), so the type system forbids an unguarded install. This enforces D-04 structurally rather than by test-only convention. Delete or rewrite `test_bpf_filter_instruction_count`.
3. New `build_seccomp_tcp_only_network_filter` (23-insn tail, 29 total) and `build_seccomp_openat_notify_filter` (extract the inline array).
4. Wire the baseline in `apply_with_abi_inner` right after the existing `BlockAll` fallback install (linux.rs:~1183-1192): when `handle_tcp` and Landlock network is active, install `BlockAll` (Blocked, no ports) or `TcpOnly` (Blocked-with-ports, ProxyOnly, AllowAll-with-tcp-ports), mirroring upstream `static_network_baseline_filter`/`selected_static_network_filter`. `SeccompOpts::external_tcp()` (handle_tcp false) installs nothing, consistent with `validate_external_tcp_delegation`. Skip `PreparedLandlockSandbox`, `StaticNetworkFilter::raw` and everything `*_raw` (D-12).
5. Do NOT edit the proxy filter's socket-type logic in this phase; stacking the TcpOnly baseline on ProxyOnly closes UDP without it (Open Question 4).

**Builder inventory (fork, `linux.rs`):** the only seccomp program sites in the workspace (grep for `SockFilter|SECCOMP_SET_MODE_FILTER|seccompiler|libseccomp` returns only this file): (1) inline openat/openat2 notify array inside `install_seccomp_notify` :1728-1840; (2) `build_seccomp_block_network_filter` :1848 (10 insns) via `install_seccomp_block_network` :1921; (3) `build_seccomp_proxy_filter` :2493 (23 insns, Vec) via `install_seccomp_proxy_filter` :2807; (4) `build_seccomp_af_unix_filter` :2729 (8 insns) via `install_seccomp_af_unix_filter` :2828; (5) `build_seccomp_af_unix_nogrant_filter` :2847 (6 insns) via `install_seccomp_af_unix_nogrant_filter` :2909 (called from `exec_strategy.rs:1629`). Both notify installers funnel through `install_seccomp_notify_filter` :2948. Also `probe_seccomp_block_network_support` :1966 calls (2) in a forked child: it goes through the guarded path automatically.

**Tests that index filter slots and must be updated (shift +6, lengths):** `test_build_seccomp_block_network_filter` (:4096, len 10 to 16), `test_build_seccomp_proxy_filter_with_bind` (:4634, len 23 to 29; indexes 6, 19-22), `..._without_bind` (:4668, index 20), `test_build_seccomp_af_unix_filter_notifies_all_syscalls` (:4681, len 8 to 14), `test_build_seccomp_af_unix_nogrant_filter_denies_send_family` (:4706, len 6 to 12). Runtime fork tests at :4853, :5040, :5271 install real filters via `fork()` and exercise connect/bind; they are Linux-only and remain valid as end-to-end checks, but they run only when seccomp-notify is permitted in the container.

**#2042 plumbing:** `SupervisorConfig` is constructed at 13 sites: exec_strategy.rs (10, all in tests, lines ~5510-6249), supervisor_linux.rs (2, tests), supervised_runtime.rs:~453 (1, production). Each new field needs `#[cfg(target_os = "linux")]` like `proxy_bind_ports`. Production values: `proxy_connect_ports = caps.localhost_ports().to_vec()`, `proxy_connect_port_ranges = caps.localhost_port_ranges().to_vec()`. **Gap in D-13c:** fork's `proxy_bind_port_ranges` already carries `caps.localhost_port_ranges()` (supervised_runtime.rs:~455) but `proxy_bind_ports` carries only `ProxyOnly.bind_ports`, not `caps.localhost_ports()`. Upstream's bind arm also honours discrete `localhost_ports`; to match, extend `proxy_bind_ports` (union with `caps.localhost_ports()`) or add the same discrete list to the bind check. Without it a discrete `--open-port` still cannot `bind` under the fallback. Keep the `is_loopback` conjunct: open-port must not authorize external destinations (upstream test asserts this).

**#1631 interaction check:** forcing `seccomp_proxy_fallback = true` (execution_runtime.rs) also flips `needs_child_ipc` (exec_strategy.rs:772-776) and `linux_network_notify_mode` (supervised_runtime.rs:462) on V4+ kernels; `test_supervisor_loop_proxy_only_v4_no_deadlock` (exec_strategy.rs:~5794) documents the OLD invariant ("seccomp_proxy_fallback false on V4+, parent must NOT recv a notify fd") and builds a config with `LinuxNetworkNotifyMode::ProxyOnly` while the child never sends an fd. Re-read that test: its doc comment and name assert the pre-#1631 behavior and need rewriting, or the suite will describe a contract the code no longer has.

## Common Pitfalls

### Pitfall 1: Subpath network deny silently overridden by later allows
**What goes wrong:** `(deny network-outbound (subpath dir))` emitted before `(allow network-outbound (regex ^dir/[^/]+$))` loses under last-match-wins; the directory deny looks present in the profile text but does nothing for explicitly-granted children.
**How to avoid:** D-08 order (network platform rules after the network section) AND a profile-text test with grant < deny < bypass.
**Warning signs:** the new test passes while an end-to-end socket connect still succeeds on macOS.

### Pitfall 2: Fail-closed writability breaks fixtures
`Undetermined` = writable, so fake paths flip existing tests RED. Rewrite onto real temp files; do not weaken the helper.

### Pitfall 3: Escaper mirrors drift
`capability_ext::regex_escape_path` lacks `"` today (injection into `regex #"…"`), macos.rs's has it. Fix all mirrors and share a corpus. The `\"` escape inside a `#"…"` raw regex literal is asserted by upstream's own tests but I could not verify the Seatbelt reader semantics on this host [ASSUMED]; HUMAN-UAT on macOS must apply a profile containing a path with `"` and confirm it is rejected or matched literally, not parsed as new s-expressions. Control characters are already rejected by every mirror except `capability_ext::regex_escape_path`, which has no error path (returns `String`); making it `Result` is part of the class fix.

### Pitfall 4: Guarded-filter length and jump arithmetic
BPF jumps are relative, so tails need no change, but any test asserting absolute slot numbers breaks; `prepend_seccomp_arch_guard::<N, M>` const-asserts `M == N + 6`. u16 `len` in `SockFprog` (max 4096 insns) is fine.

### Pitfall 5: x32 check on aarch64
The `JSET X32_SYSCALL_BIT` test applies on both archs upstream; aarch64 syscall numbers are < 0x4000_0000 so it is harmless there. Keep it unconditional (simpler, fail-closed), record it.

### Pitfall 6: "Foreign arch killed or denied for ALL builders" (D-13)
Wrong for the openat-notify filter: upstream returns ALLOW and says why (32-bit processes under capability elevation must keep working; the filter only expands access and the Landlock floor still applies). Use the per-builder table and test the TABLE, not a blanket "all deny".

### Pitfall 7: Cross-test container has no python3 and may restrict seccomp
Pure-data BPF tests need neither. Existing fork-based runtime filter tests already return early if installation fails. Do not add python-dependent Linux tests; `socket_access_run.rs` Linux tests that need python silently skip and must not be counted.

### Pitfall 8: Env mutation in tests
Keychain tests read `HOME` (`macos.rs:253`); any new test must save/restore.

## State of the Art

| Old (fork today) | Current (upstream v0.81) | Impact |
|---|---|---|
| exact-path macOS socket deny | `subpath` for dirs/non-existent, `path` for existing leaf, bypass re-allows | dir deny now works; bypass of a granted socket works |
| seccomp only when Landlock lacks AccessNet | static baseline always (UDP/raw/netlink/io_uring denied) | closes UDP exfil under `--block-net` on V4+ |
| filters assume native ABI | arch + x32 guard on every filter | closes i386 `socketcall`/x32 aliasing |
| `@git:` trusts any global/system config value | drops values whose origin file the agent can write | GHSA-222m |

**Deprecated:** none in this fork's scope.

## Assumptions Log

| # | Claim | Section | Risk if Wrong |
|---|-------|---------|---------------|
| A1 | `\"` inside Seatbelt `regex #"…"` is an effective escape (upstream tests assume it) | Pitfall 3 | Escaping `"` does not close the breakout; need to reject `"` in paths instead. macOS-only UAT |
| A2 | Exact `GIT_*` variable list to scrub | UNIXP-02 | A missed override (e.g. `GIT_CONFIG_PARAMETERS`) leaves attacker influence. Prefer wholesale `GIT_*` prefix scrub |
| A3 | `cross test` linux-gnu container permits `seccomp(2)` filter install for the fork-based runtime tests | Validation | Those 3 runtime tests self-skip; pure-data tests unaffected |
| A4 | Operator agrees to treat UDP-closing via TcpOnly stacking on ProxyOnly (Open Question 4) | UNIXP-03 | If not, proxy filter's own socket-type check must be edited |
| A5 | macOS `x86_64-apple-darwin` zigbuild clippy `--all-targets` builds macOS test modules (it compiles cfg(macos) tests but does not run them) | Validation | If `--all-targets` fails to link tests, tests are unchecked until macOS CI |

## Open Questions (RESOLVED)

1. **(RESOLVED D-16) Wire `emit_protected_root_deny_rules`?** It has no caller; D-07's "becomes live" is only true for the leaf fn. Recommendation: keep dead, keep its `allow(dead_code)`, state it in the disposition, add a characterization test that it emits `subpath` network deny so a future wiring is safe. Operator can request wiring separately.
2. **(RESOLVED D-17) D-13 vs upstream for openat notify** (ALLOW vs deny): recommend the per-builder table above; this changes D-13's wording ("killed or denied ... ALL builders") for one builder. Flagged, not silently changed.
3. **(RESOLVED D-18) Token drops in `add_deny_access` (:1035):** dropping removes a deny (fail-open). Recommend warn-but-keep for deny lists, drop for allow/read/write/bypass lists.
4. **(RESOLVED D-21) ProxyOnly UDP:** the fork's proxy filter still allows UDP `AF_INET` sockets (upstream tightened them to TCP). Recommend applying the TcpOnly baseline in ProxyOnly (upstream maps `ProxyOnly => TcpOnly`) rather than editing the proxy filter.
5. **(RESOLVED D-19) Fixed-point snapshot (D-12a):** recommend adopting it; locked text only requires the literal snapshot. Needs operator ack only if the planner treats it as a decision change.
6. **(RESOLVED D-20) PATH writability filter for `git`:** ship the absolute-entries filter now; the `HookWriteScope`-based PATH filter is a small addition; planner picks.

## Environment Availability

| Dependency | Required By | Available | Version | Fallback |
|------------|------------|-----------|---------|----------|
| `cargo` / Rust (pinned 1.98.1 via rust-toolchain.toml) | everything | yes | rust-toolchain.toml | — |
| `git` (Windows build) | UNIXP-02 local tests | yes | 2.54.0.windows.1 | — |
| Docker Desktop | `cross` linux-gnu | yes | 29.7.2 | documented-failure PARTIAL only |
| `cross` | linux-gnu clippy/test | yes | in ~/.cargo/bin | — |
| `cargo-zigbuild` | darwin clippy | yes | in ~/.cargo/bin | — |
| rustup target `x86_64-apple-darwin` | darwin gate | yes (per-toolchain; checklist warns to re-check under pinned channel) | — | `rustup target add` per checklist |
| `python` 3.12.10 | Windows host python tests | yes (`python3` is a Store stub) | — | — |
| python3 in `cross` container | Linux python tests | no | — | rewrite test without python or flag as not-run |
| macOS host | UNIXP-01 runtime proof | no | — | HUMAN-UAT / macOS CI (push hold applies) |
| aarch64 qemu in `cross` | aarch64 `NATIVE_AUDIT_ARCH` runtime | unknown | — | `cross clippy --target aarch64-unknown-linux-gnu` compile-only |

**Missing with no fallback:** macOS runtime execution (accepted, D-06).

## Validation Architecture

### Test Framework
| Property | Value |
|----------|-------|
| Framework | Rust built-in test runner (+ `proptest` in nono-cli, not needed here) |
| Config file | workspace `Cargo.toml`, `rust-toolchain.toml`, `Cross.toml` (intentionally empty) |
| Quick run (Windows host, CLI) | `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::` (32 tests ran this session) |
| Quick run (Windows host, lib) | `cargo test -p nono-sandbox --lib <filter>` |
| Linux container | `cross test -p nono-sandbox --lib --target x86_64-unknown-linux-gnu sandbox::linux::tests::` and `cross test -p nono-sandbox-cli --bin nono <module>:: --target x86_64-unknown-linux-gnu` |
| Full gates | `cargo test --workspace --all-targets`, `cargo fmt --all -- --check`, the two cross clippy gates |

Every selector must report >=1 test run (memory: a wrong selector exits 0 with 0 tests). Verify with the "N passed" line.

### Phase Requirements to Test Map
| Req | Behavior | Test type | Automated command | Where it runs | File exists? |
|-----|----------|-----------|-------------------|---------------|--------------|
| UNIXP-01 | dir/missing target gets `subpath` net deny, existing leaf `path`; file rules `literal`/`subpath` | unit (pure fn, no cfg attr) | `cargo test -p nono-sandbox-cli --bin nono policy::tests::emit_macos_deny` | Windows host | Wave 0 |
| UNIXP-01 | all mirrors agree on leaf rule (policy closure replaced, protected_paths, overrides) | class/unit | `cargo test -p nono-sandbox-cli --bin nono policy::tests::deny_leaf_rule_mirrors` | Windows host | Wave 0 |
| UNIXP-01 | bypass re-allows only socket-grant ∩ bypass, `path`/regex/`subpath`, bind only for ConnectBind | unit (pure fn) | `... policy::tests::socket_bypass_intersection` | Windows host | Wave 0 |
| UNIXP-01 | network platform rules follow network section; grant < deny < bypass | unit on `generate_profile` | `cargo test -p nono-sandbox --lib sandbox::macos::tests::test_generate_profile_socket_deny` | macOS only (compile-only here via zigbuild) | Wave 0 |
| UNIXP-01 | `is_network_platform_rule` partition | unit (shared non-cfg module) | `cargo test -p nono-sandbox --lib <module>::tests::is_network_platform_rule` | Windows host | Wave 0 |
| UNIXP-01 | emit order pinned in `generate_profile` source | source-scan class test | `cargo test -p nono-sandbox --lib` (non-cfg) | Windows host (text-level only) | Wave 0 |
| UNIXP-01 SC1 | socket under denied dir refused (+ bypass control socket allowed) | integration | `cargo test -p nono-sandbox-cli --test socket_access_run filesystem_directory_deny` | macOS only; outstanding in 124-HUMAN-UAT.md | Wave 0 |
| UNIXP-01 D-11 | SPIFFE deny stays exact `path` (characterization, ALREADY SAFE) | unit | `... proxy_runtime::tests::spiffe_deny_is_exact_path` | needs macOS (guarded by `cfg!(macos)` at :638); host-runnable if rule builder is split out | Wave 0 |
| UNIXP-02 SC2 | hooks-path/attributes/include value from write-covered origin dropped; origin file kept | unit (real tempfiles) | `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::tests::drops_values_from_agent_writable_origin` | Windows host + container | Wave 0 |
| UNIXP-02 | non-writable origin kept | unit | `... keeps_values_from_non_writable_origin` | both | Wave 0 |
| UNIXP-02 | unresolvable/relative origin counts as writable (dropped) | unit | `... unresolvable_origin_is_dropped` | both | Wave 0 |
| UNIXP-02 | symlink hop into a write root drops | unit `#[cfg(unix)]` | `... symlink_origin_hop_is_writable` | container only | Wave 0 |
| UNIXP-02 | token-derived write grant (`toplevel-parent`) covering the origin drops (fixed point) | unit | `... token_derived_write_grant_hides_origin` | both | Wave 0 |
| UNIXP-02 | order independence: any permutation of the six lists yields the same result | unit | `... snapshot_is_order_independent` | both | Wave 0 |
| UNIXP-02 | 7cwr: common-dir/worktree/toplevel-parent outside workdir repo dropped; backlink exemption | unit (pure check fn) + real-git test | `... post_resolution_check_*` | both | Wave 0 |
| UNIXP-02 | git spawn: absolute path, relative PATH entry ignored, `GIT_DIR` etc. cleared | unit + real-git test | `... git_spawn_*` | both (Unix PATH semantics in container) | Wave 0 |
| UNIXP-02 | writable-root rule agrees with hook_integrity (D-04) | class test | `... write_scope_agrees_with_hook_integrity` | Windows host | Wave 0 |
| UNIXP-03 #1590/#1636 | every builder: foreign arch (i386 0x40000003, x32 bit) gets table action; native syscalls unchanged | unit (BPF interpreter) | `cross test -p nono-sandbox --lib --target x86_64-unknown-linux-gnu sandbox::linux::tests::arch_guard` | container only (whole `linux` module is cfg(linux); NOT runnable on Windows) | Wave 0 |
| UNIXP-03 | install functions accept only `ArchGuarded` (compile-time) | compile | `cross clippy ...` | container | Wave 0 |
| UNIXP-03 | TcpOnly: UDP/raw/netlink socket denied; TCP stream, AF_UNIX allowed; BlockAll when no ports | unit (interpreter) | `... sandbox::linux::tests::tcp_only_baseline` | container | Wave 0 |
| UNIXP-03 | baseline selection by `NetworkMode` x ports x `handle_tcp` | unit (pure fn) | `... static_network_baseline_filter` | container | Wave 0 |
| UNIXP-03 #2042 | open-port connect/bind allowed on loopback only; external denied; out-of-range denied | unit | `cross test -p nono-sandbox-cli --bin nono exec_strategy::supervisor_linux::tests::proxy_only_allows_explicit_localhost` | container | Wave 0 |
| UNIXP-03 #1631 | ProxyOnly on V4+ sets `seccomp_proxy_fallback` true; WSL2 branch untouched | unit (extract pure decision fn) | `... execution_runtime::tests::proxy_fallback_*` | container (Linux-gated) | Wave 0 |
| UNIXP-03 #1539 | group-sourced keychain cap ignored; dir grant covering DB counts | unit | `cargo test -p nono-sandbox --lib sandbox::macos::tests::..keychain..` | macOS only; extract predicate for host test | Wave 0 |
| UNIXP-03 #1637/#1657 | hex-suffix regex, `file-read-metadata`, `"` escaped at all mirrors; unlink-of-temp rule | unit (shared corpus) | `cargo test ... escape_seatbelt_regex` | Windows host if non-cfg | Wave 0 |
| Both gates | clippy cross-target | gate | the two commands in CLAUDE.md | host (Docker/zig) | n/a |

### Sampling Rate
- **Per task commit:** the touched module's selector on the Windows host (UNIXP-01/02) or `cross test` (Linux items), plus `cargo fmt --all -- --check`.
- **Per wave merge:** `cargo test --workspace --all-targets` on host, `cross test` of linux modules, both cross clippy gates.
- **Phase gate:** all of the above green; 124-HUMAN-UAT.md lists the macOS runtime items as outstanding.

### Perturbation strategy (per requirement; sequential, no `crates/` edits during a run)
- **UNIXP-01:** revert the leaf test to `is_file()` or the net filter to `path` (host unit test must go RED); move the network-platform loop back before the network section (macOS profile-text test RED, plus source-scan test RED on host); drop one of {original, canonical, parent_resolved} emission (mirror test RED); remove `"` from one escaper mirror (shared-corpus test RED). The SC1 integration test has no local perturbation; mark compile-only.
- **UNIXP-02:** neutralize the drop (`continue` removed) => drop tests RED; make `Undetermined` return `NotRequired` => unresolvable test RED; remove the fixed-point iteration => token-derived-grant test RED; shuffle list order => order-independence test; reintroduce bare `Command::new("git")` => spawn test RED (assert via the single constructor function, and a source-scan counting `Command::new("git")` == 0 outside the constructor, like Phase 123's `every_env_filter_call_site...`).
- **UNIXP-03 seccomp:** remove the guard from ONE builder at a time (five runs); the all-builders enumeration test must go RED for exactly that builder. Flip one mismatch action (ERRNO<->ALLOW) => table test RED. Drop the JSET x32 check => x32 case RED. Change `NATIVE_AUDIT_ARCH` low bit => native-syscall test RED. These run under `cross test` only (record "runs under cross"). #2042: remove the `is_loopback` conjunct => external-destination assertion RED; remove range handling => range assertion RED. #1631: revert the arm to `!has_network()` => extracted-decision test RED.

### Wave 0 Gaps
- [ ] Test-only BPF interpreter (port of `evaluate_static_bpf_with_arch`, incl. `BPF_ALU|BPF_AND` and `JSET`) in `linux.rs` tests.
- [ ] Non-cfg module for `is_network_platform_rule`/partition, `escape_seatbelt_regex_path`, `emit_macos_deny_rules_for_path`, `emit_macos_socket_bypass_rules`.
- [ ] `HookWriteScope` non-test constructor + extend; neutral doc.
- [ ] Rewrite the ~8 `dynamic_tokens` fixtures onto real temp files; add a `WriteScope`-style parameter to `parse_paths_from_stdout`/`dispatch_token`/`expand_dynamic_tokens` and the Windows stub (capability_ext.rs:26) so signatures match across cfg arms.
- [ ] Rewrite `test_bpf_filter_instruction_count`, five slot-indexing builder tests, and `test_supervisor_loop_proxy_only_v4_no_deadlock` docs.
- [ ] 124-HUMAN-UAT.md (macOS SC1, `"`-escape semantics, keychain behavior) and `124-UNIXP03-DISPOSITIONS.md`.

## Security Domain

### Applicable ASVS Categories
| ASVS Category | Applies | Standard Control |
|---------------|---------|-----------------|
| V4 Access Control | yes | Deny-by-default Seatbelt/seccomp; `is_user_intent` gating; write-scope gating of config trust |
| V5 Input Validation | yes | Seatbelt string/regex escaping with control-char rejection; fatal on malformed security entry (D-02); component-wise path compare |
| V12 Files and Resources | yes | Canonicalize + per-hop symlink check for origin files; no TOCTOU-prone single check (accept residual, note) |
| V6 Cryptography | no | none touched |
| V2/V3 | no | none touched |

### Known Threat Patterns
| Pattern | STRIDE | Standard Mitigation |
|---------|--------|---------------------|
| Seatbelt profile injection via `"` in a path | Tampering/EoP | Escape `"`, reject control chars, shared corpus across all escapers |
| Last-match-wins override of a deny | EoP | Emit network deny after network allows (D-08) |
| Compat-ABI (i386 `socketcall`, x32) bypass of seccomp mediation | EoP | Arch+x32 guard as first filter prologue, typed so it cannot be skipped |
| UDP/raw sockets outside Landlock TCP scope | Info disclosure | Static TCP-only baseline |
| Agent-writable git config promoting paths to grants | EoP | Drop values whose origin is under a write root; per-hop, fail-closed |
| Attacker-controlled repo (`.git` gitdir pointer, `GIT_*` env, PATH/cwd) | EoP | post-resolution membership check, env scrub, absolute git |
| Residual TOCTOU: origin file becomes writable or swapped after check | Tampering | Accepted; checked at launch against the grants that sandbox will actually hold |

## Sources

### Primary (HIGH confidence, read this session)
- Local tree: `crates/nono/src/sandbox/{linux.rs,macos.rs,mod.rs}`, `crates/nono/src/capability.rs`, `crates/nono-cli/src/{policy.rs,protected_paths.rs,capability_ext.rs,dynamic_tokens.rs,hook_integrity.rs,execution_runtime.rs,supervised_runtime.rs,proxy_runtime.rs,exec_strategy.rs,exec_strategy/supervisor_linux.rs,command_runtime.rs}`, `crates/nono-cli/tests/socket_access_run.rs`, `Cross.toml`, `.planning/templates/cross-target-verify-checklist.md`
- Upstream commits via local `git show`: 301d2c20, d34f7a28, 1a089f84 (+ `broker_path.rs`, `caps_grant`), 503d58f1, 291fdb2f, 5be192ad, 2a003043, 32c89336, 5f0b95a0, 36243aa5
- Live run: `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::` => 32 passed on the Windows host; `docker`/`cross`/`cargo-zigbuild`/git versions probed
- `.planning/quick/261014-jtz-.../261014-jtz-UPST13-FEATURE-REVIEW.md` lines 226-314

### Secondary / Tertiary
- None. No external web research was needed; all facts are in the repo and the local upstream objects. Seatbelt reader semantics for `\"` in `#"…"` is unverified (A1).

## Metadata

**Confidence breakdown:**
- Standard stack: HIGH (no new packages; all symbols read)
- Architecture: HIGH for Linux/UNIXP-02 facts; MEDIUM for macOS runtime behavior (compile-only here)
- Pitfalls: HIGH (each traced to a read line or a read upstream diff)

**Research date:** 2026-10-18
**Valid until:** 2026-11-17 (tree is stable; invalidated by any edit to the cited files)
