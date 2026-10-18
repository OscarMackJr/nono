# Phase 124: Unix-Tier Security Parity - Context

**Gathered:** 2026-10-18
**Status:** Ready for planning
**Mode:** `--auto`. Every gray area was resolved with the recommended option, and the alternatives are logged in 124-DISCUSSION-LOG.md. The operator has not reviewed these choices.

<domain>
## Phase Boundary

This phase closes the Unix-only gaps that the UPST13 review found, on the Linux (Landlock + seccomp) and macOS (Seatbelt) tiers. None of these gaps exist on Windows.

- **UNIXP-01:** on macOS, `filesystem.deny` on a directory blocks Unix-socket connects beneath it (upstream 301d2c20 + d34f7a28, applied together).
- **UNIXP-02:** `@git:` dynamic-token values whose origin the agent can write are dropped (upstream 1a089f84). The fork tokens are `@git:hooks-path`, `@git:config-files` and `@git:common-dir`; the requirement's `@git:files` means `config-files`. The phase also adds the fork's own post-resolution check for the worktree and common-dir redirect.
- **UNIXP-03:** the Seatbelt/seccomp parity set is absorbed, with a per-PR disposition table. The PRs are #1539, #1590, #1636, #1631 and #2042, plus the optional #1637, #1657 and #1876. Both cross-target clippy gates must pass.

Out of scope:
- Windows behaviour changes. The `dynamic_tokens` Windows stub and the PROF-04 cross-platform no-op stay as they are.
- The `LinuxSandboxPolicy` refactor and the raw/prepared seccomp staging (D-12).
- The #1876 DNS opt-out FFI (D-15).
</domain>

<decisions>
## Implementation Decisions

### Carried forward (already decided; do not re-ask)
- **D-01:** The Phase 122 D-04 and Phase 123 D-01 process rules apply unchanged:
  - Every new test is RED on the pre-change fork, and gets a perturbation proof.
  - Perturbation runs are sequential. Nothing edits `crates/` while one is running.
  - Cfg-gated Unix code gets cross-target clippy on both targets: `cross` for linux-gnu, and `cargo-zigbuild` for darwin with `SDKROOT` unset.
  - Every test selector must run at least one test. The real package names are `nono-sandbox`, `nono-sandbox-proxy` and `nono-sandbox-cli` (use `--bin nono`).
  - `.planning/` text describes only the fork's behaviour.
  - Never run the `gsd-sdk` STATE/ROADMAP writers.
- **D-02:** A malformed security-relevant entry is a fatal error that names the entry (122 D-06, 123 D-02).
- **D-03:** The disposition vocabulary is ABSORB / ADAPTED / ALREADY PRESENT / ALREADY SAFE / SKIP / DEFER. Every row needs a symbol-level read, not file presence. An ALREADY SAFE row gets a characterization test, recorded as the explicit RED exception (122 D-23).
- **D-04:** Plan by CLASS, not by finding (P117 lesson). Assert the classification rule across mirror sites, for example both the policy.rs deny closure and protected_paths.

### Where Unix tests run (host constraint)
- **D-05:** Linux runtime tests run under `cross test` in the linux-gnu container. That container has no `python3` (v3.6 lesson), so tests that need python must be rewritten or flagged. A skipped test does not count as passing.
- **D-06:** macOS tests are compiled locally (`cargo-zigbuild clippy --all-targets`) but cannot run on this host. The UNIXP-01 integration test proves success criterion 1 only once it runs on macOS. Its runtime result goes in 124-HUMAN-UAT.md as an outstanding macOS CI/host check. It is NOT recorded as verified.
  - The push hold (GHSA-9r8q) still applies, so do not push to get macOS CI.
  - The perturbation proof for macOS-only rows is a unit test on the generated Seatbelt profile text, which runs on any host because the profile generator is a pure function where possible. Where it is not, the planner records the row as compile-only.

### UNIXP-01: macOS directory deny covers sockets (301d2c20 + d34f7a28)
- **D-07:** Absorb both commits in ONE plan, adapted to the fork:
  - Add `emit_macos_deny_rules_for_path`. A directory or a not-yet-existing target gets a `subpath` network-outbound deny; an existing leaf gets a `path` deny. Leaf detection changes from `is_file()` to `!is_dir()`.
  - Route the policy.rs deny closure at about lines 775-797 and `protected_paths::emit_deny_rules_for_path` through the new function. Drop the `#[allow(dead_code)]` once it has a caller.
  - Keep the fork-only PROF-04 cross-platform no-op branch in `apply_deny_overrides`.
- **D-08:** Port `is_network_platform_rule` so that network platform rules are emitted AFTER the network section. Without it, the later socket allow rules override the subpath deny. This deliberately changes the Phase 112 (8f84d454) ordering. Add a profile-text unit test that pins the new order, and record the change in the disposition table.
- **D-09:** Port `emit_macos_socket_bypass_rules` and `socket_bypass_intersection`. They re-allow a socket only where a `bypass_protection` path overlaps a user-intent `UnixSocketCapability`. Regex-escape with the fork's existing escaper, extended as needed; any new escaper must escape `"` (see D-14).
- **D-10:** Rewrite the upstream integration tests on the fork harness (`setup_isolated_home`, `run_nono`, `python3_available`). Do not import `nono_test!`. Tighten the existing policy.rs:~2051 unit test so it asserts `subpath` versus `path`.
- **D-11:** The proxy socket deny at `proxy_runtime.rs:~641` stays an exact `path` rule, because it targets a leaf socket. Record it as ALREADY SAFE, with a characterization test.

### UNIXP-02: agent-writable @git origins
- **D-12a:** Pre-compute the write-capable grants before any dynamic-token expansion: group grants plus the literal profile `fs.write` and `fs.allow` entries. `parse_paths_from_stdout` (and `dispatch_token` / `expand_dynamic_tokens`) receive this snapshot, so the order in which caps are expanded can never hide a writable origin.
  - Thread the snapshot through every caller in capability_ext.rs.
  - Keep the fork-only `unquote_origin_path`.
- **D-12b:** "Agent-writable" means the path is under any Write or ReadWrite grant, compared on canonical paths by component and checked per symlink hop. Reuse the Phase 123 WR-04 writable-root helper in `hook_integrity.rs` if it fits the Unix path cleanly. Otherwise implement an equivalent and assert both sites agree on the rule (D-04). An origin that cannot be resolved counts as writable.
- **D-12c:** For 7cwr, keep `git rev-parse` and add a post-resolution check. A `common-dir`, worktree or toplevel-parent result outside the workdir's own repository toplevel is dropped, unless `<common>/worktrees/*/gitdir` backlinks to the workdir.
  - Clear `GIT_DIR`, `GIT_COMMON_DIR`, `GIT_WORK_TREE` and the other `GIT_*` overrides from the env of the spawned `git`.
  - Resolve `git` the way the fork resolves other broker binaries, not from an agent-controlled cwd PATH. If the fork has no helper for this, use the absolute PATH lookup from the supervisor's own environment and record it.
  - Not porting upstream's `resolve_git_dir` / `verify_worktree_backlink` is recorded as ADAPTED.
- **D-12d:** A dropped value is logged at warn level with the token name and the reason, and is NOT fatal. Dropping is the upstream semantics, and the profile itself is not malformed, so D-02 does not apply.

### UNIXP-03: Seatbelt/seccomp parity set
- **D-12:** #1590 is ADAPTED. Port only `seccomp_arch_guard`, the arch constants and the TCP-only network baseline, on the fork's `SeccompOpts`. SKIP the `PreparedLandlockSandbox` staging and the `LinuxSandboxPolicy` refactor; that is a standing CORE residual.
- **D-13:** #1636 is ABSORBED together with D-12's arch guard. Every fork seccomp filter starts with the arch check, i386 `socketcall` is handled, and the compat ABI is allowed where upstream allows it. This is the real x32/i386 aliasing gap. Each filter builder gets a test that a foreign-arch `seccomp_data` is killed or denied, asserted across ALL builders (D-04).
- **D-13b:** #1631 is ADAPTED. The ProxyOnly seccomp destination check always runs (the `else if needs_proxy` arm), and the fork's WSL2 branch is left untouched.
- **D-13c:** #2042 is ABSORBED with explicit plumbing. Add `proxy_connect_ports` and `proxy_connect_port_ranges` to the Unix `SupervisorConfig`, mirroring `proxy_bind_ports`, rather than a whole `caps` field. Populate them in supervised_runtime.rs. `decide_network_notification` honours them.
- **D-13d:** #1539 is ABSORBED. Group-sourced keychain caps no longer bypass the deny (`is_user_intent`), and a directory grant that covers a keychain DB counts.
- **D-14:** #1637 (optional) is ABSORBED, small: the hex-suffix temp regex, `file-read-metadata`, and `"` escaping in `regex_escape_path`. The `"` escape closes a Seatbelt string breakout and is not optional in practice.
- **D-14b:** #1657 (optional) is ABSORBED for the policy.rs unlink-of-atomic-temp half only, if the D-09 escaper is present. The `prepare_claude_json_redirect` half is SKIPPED as unrelated.
- **D-15:** #1876 (optional) is DEFERRED. It changes `bindings/c` and would force nono-py and nono-ts rebuilds, which is out of proportion for an optional item. Because no plan changes `bindings/c`, the UNIXP-03 rebuild clause does not trigger. If any plan does end up touching `bindings/c`, it must rebuild both bindings.

### Research follow-ups (auto-resolved 2026-10-18 after 124-RESEARCH.md; operator has not reviewed)
- **D-16 (refines D-07):** `protected_paths::emit_protected_root_deny_rules` has no caller. Port the socket deny into `emit_deny_rules_for_path` so the mirror stays consistent, but leave the root chain unwired.
  - Keep its `allow(dead_code)`, and do NOT claim that protected roots block sockets.
  - The live path is `add_deny_access_rules` (policy.rs:~723), and UNIXP-01 is proven there.
  - Wiring protected roots is recorded as DEFER.
- **D-17 (refines D-13):** the response to a foreign-arch syscall is set per builder, following upstream 5be192ad.
  - The network and af_unix filters (block-network, proxy, af_unix, af_unix_nogrant) KILL or deny on an arch mismatch.
  - The openat-notify filter ALLOWs on a mismatch, as upstream does, so 32-bit processes under capability elevation are not broken. Landlock still enforces the filesystem for those processes.
  - The fork-only `build_seccomp_af_unix_nogrant_filter` is included.
  - The install functions accept only an `ArchGuarded` wrapper type, so an unguarded filter is a compile error. The per-builder test asserts the mismatch response from the research table.
- **D-18 (refines D-12d):** a dropped value is handled according to the list it would land in.
  - Allow, read and write lists: the value is dropped, with a warning.
  - Deny lists (`add_deny_access` and the other deny lists): the value is KEPT, with a warning. Dropping it would remove a deny and fail open, and an extra deny is safe.
- **D-19 (strengthens D-12a):** the write-grant snapshot covers every write source:
  - the workdir
  - the CLI grants from `add_cli_overrides`
  - `policy.add_allow_*`
  - the non-config dynamic-token outputs in write lists, such as `@git:toplevel-parent`

  Iterate to a bounded fixed point (cap the passes; fail closed if the cap is hit). Reuse `hook_integrity::HookWriteScope::from_capabilities` plus `pin_requirement` with a non-test constructor, and assert one rule at both sites (D-04). Move the fake-path dynamic_tokens tests to real tempfiles.
- **D-20 (refines D-12c):** to resolve `git`, filter PATH to absolute entries only, and drop any entry that `HookWriteScope` says is agent-writable. Resolve with `which::which_in`, scrub `GIT_*` from the environment, and only then apply the test seam's `.env()` calls. An agent-writable PATH directory holding a `git` binary would otherwise run agent code unsandboxed in the supervisor.
- **D-21 (refines D-12):** stack the #1590 static TcpOnly baseline on both Blocked and ProxyOnly under Landlock V4+. This closes UDP without editing the proxy filter's socket-type logic. #2042 also extends `proxy_bind_ports` with the discrete `localhost_ports`, in addition to the new connect fields.
- **D-22 (refines D-08):** `is_network_platform_rule` and the partition helper go in a module without `cfg(target_os)`, so the ordering unit test runs on every host. In addition, a source-scan test pins `generate_profile`'s emit order, following the Phase 123 precedent. The macOS runtime proof stays in HUMAN-UAT (D-06).
- **D-23:** the three Seatbelt regex escapers share one test corpus, which includes `"`, `\`, regex metacharacters and newlines. UNIXP-01's escaper lands in an earlier wave than #1657.

### Claude's Discretion
- Wave layout and plan count. The constraint: UNIXP-01 is one plan, and the #1590 + #1636 arch guard is one plan, since #1636 depends on it.
- Whether the macOS profile-text unit tests sit in policy.rs or macos.rs.
- The disposition doc filename. Suggested: `124-UNIXP03-DISPOSITIONS.md`, in the 122 NETH05 table format.
</decisions>

<canonical_refs>
## Canonical References

**Downstream agents MUST read these before planning or implementing.**

### Scope and requirements
- `.planning/REQUIREMENTS.md`: UNIXP-01..03, lines ~252-256.
- `.planning/ROADMAP.md`: the Phase 124 block, with its goal and 3 success criteria.
- `.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md`: GHSA-222m and GHSA-7cwr (~226-303), GHSA-q7m6 (~112, ~305-314), and the Seatbelt/seccomp rows (~115-125).
- `.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/inputs/upstream-ghsa.md`.
- Upstream commits, available locally:
  - 301d2c20, d34f7a28 (UNIXP-01)
  - 1a089f84 (UNIXP-02), and 77725089 (#1780, upstream's 7cwr resolver, for reference only)
  - 503d58f1 (#1539), 291fdb2f (#1590), 5be192ad (#1636), 2a003043 (#1631), 32c89336 (#2042), 5f0b95a0 (#1637), 36243aa5 (#1657), c5f496e9 (#1876)

### Prior-phase rules carried forward
- `.planning/phases/122-network-filter-credential-route-hardening/122-CONTEXT.md`: D-04 process rules, D-06, D-23.
- `.planning/phases/122-network-filter-credential-route-hardening/122-NETH05-DISPOSITIONS.md`: the disposition table format.
- `.planning/phases/123-pack-profile-snapshot-and-audit-integrity/123-PERTURBATION-EVIDENCE.md`: the perturbation evidence format.
- `.planning/phases/123-pack-profile-snapshot-and-audit-integrity/123-REVIEW-FIX.md`: WR-04, the writable-root rule in `crates/nono-cli/src/hook_integrity.rs`.

### Project rules
- `CLAUDE.md`: Path Security, Fail Secure, "Escape and validate all data used in Seatbelt profile generation", and the cross-target clippy MUST.
- `.planning/templates/cross-target-verify-checklist.md`.
</canonical_refs>

<code_context>
## Existing Code Insights

### Reusable Assets
- capability.rs: `SocketScope` (:247), `UnixSocketCapability` (:297), `covers` (:498), `unix_socket_capabilities` (:1446), `is_user_intent` (:32), `permits_bind` (:198), `localhost_ports` / `localhost_port_ranges` (:1535/:1541).
- policy.rs: `escape_seatbelt_path` (:409), the deny closure (:775-797), `apply_deny_overrides` (:917), `unlink_rules` (:1077-1104), `apply_macos_keychain_db_exception` (:869).
- macos.rs: `regex_escape_path_for_seatbelt` (:339), the `generate_profile` platform-rule loop (:751), the keychain check (:284), the DNS emit (:761).
- `crates/nono-cli/src/dynamic_tokens.rs`: `parse_paths_from_stdout` (:349), `unquote_origin_path` (:317), `dispatch_token` (:422-436), the `git rev-parse` calls (:83-98, :248-262), and the Windows stub (capability_ext.rs:26).
- `crates/nono-cli/src/hook_integrity.rs`: the WR-04 writable-root helper.
- linux.rs: `SeccompOpts{handle_tcp}` (:1213), `build_seccomp_block_network_filter` (:1848), plus the other filter builders.
- supervisor_linux.rs: `decide_network_notification` (:678; proxy_port check :730). exec_strategy.rs: `SupervisorConfig` (:391). supervised_runtime.rs: `proxy_bind_ports` (:453).
- `tests/socket_access_run.rs`: the fork harness (:22-63), and `filesystem_deny_blocks_unix_socket_connect_on_macos` (:196).

### Established Patterns
- Fork-owned copies of upstream modules carry a reconciliation note; the dynamic_tokens.rs:1-16 note is the model. Keep the note and update it.
- Seatbelt rules are generated as strings, so every path is escaped and covered by profile-text unit tests.

### Integration Points
- capability_ext.rs:716-813, :1035, :1136: the dynamic-token callers that need the caps snapshot.
- execution_runtime.rs:443-483: the WSL2 branch and the ProxyOnly arm (#1631).
- `protected_paths.rs:222-231`: currently dead; it becomes live under D-07.
</code_context>

<specifics>
## Specific Ideas
- The fork comment at policy.rs:~792 ("not subpath") describes the GHSA-q7m6 bug itself. Remove it with the fix.
- The `"` escape gap in `capability_ext.rs::regex_escape_path` (:464-475) is a Seatbelt string breakout from a path. Treat it as a security fix, not a polish item.
</specifics>

<deferred>
## Deferred Ideas
- #1876 DNS opt-out (`block_dns`, `nono_capability_set_block_dns`): its FFI change would force binding rebuilds. Candidate for a later sync.
- The #1590 `PreparedLandlockSandbox` raw/prepared staging and the `LinuxSandboxPolicy` refactor: a standing CORE residual.
- The #1657 `prepare_claude_json_redirect` / `initialize_claude_json` half.
- Upstream's `resolve_git_dir` / `verify_worktree_backlink` resolver (#1780), replaced here by the D-12c check.
- `sanitize_broker_path_for_binary`, if the fork has no equivalent. D-12c records the interim lookup.
</deferred>

---

*Phase: 124-unix-tier-security-parity*
*Context gathered: 2026-10-18 (auto mode)*
