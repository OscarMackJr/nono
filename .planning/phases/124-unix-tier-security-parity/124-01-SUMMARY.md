---
phase: 124-unix-tier-security-parity
plan: 01
subsystem: sandbox-macos-seatbelt
tags: [seatbelt, unix-socket, deny, bypass, regex-escape, GHSA-q7m6]
requires: []
provides:
  - cfg-free sandbox::seatbelt_rules (is_network_platform_rule, partition_platform_rules, regex_escape_path_for_seatbelt)
  - policy::{is_deny_leaf, emit_macos_deny_rules_for_path, escape_seatbelt_regex_path, socket_bypass_intersection, emit_macos_socket_bypass_rules}
affects: [124-06 (hex-suffix regex and call sites build on the unified escaper), 124-07 (perturbation proofs)]
tech-stack:
  added: []
  patterns: ["class-level single definition asserted at every mirror", "SEATBELT-ORDER marker source-scan test"]
key-files:
  created:
    - crates/nono/src/sandbox/seatbelt_rules.rs
  modified:
    - crates/nono/src/sandbox/mod.rs
    - crates/nono/src/sandbox/macos.rs
    - crates/nono-cli/src/policy.rs
    - crates/nono-cli/src/protected_paths.rs
    - crates/nono-cli/src/capability_ext.rs
    - crates/nono-cli/src/proxy_runtime.rs
    - crates/nono-cli/tests/socket_access_run.rs
key-decisions:
  - "seatbelt_rules is declared #[cfg(any(target_os = \"macos\", test))] with no allow(dead_code); its only non-test consumer is macos.rs"
  - "socket_bypass_intersection is used by the emitter (not test-only) so no dead-code allow is needed on the darwin build"
  - "bypass re-allow is narrowed (upstream shape): a bypass narrower than a DirSubtree grant re-allows only the bypass subtree"
requirements-completed: [UNIXP-01, UNIXP-03]
duration: ~1h
completed: 2026-10-18
---

# Phase 124 Plan 01: macOS directory deny blocks socket connects Summary

A `filesystem.deny` on a directory now emits `(deny network-outbound (subpath ...))`, network platform rules are emitted after the network section, a granted control socket can be re-allowed through `bypass_protection`, and the Seatbelt regex escapers escape the double quote and reject control characters. Linux and Windows hosts verified the pure logic; the macOS runtime behaviour is NOT verified (see HUMAN-UAT).

## Commits

| Task | Commit | Description |
|------|--------|-------------|
| 1 (RED) | 147dde51 | stubs, module, markers, RED tests, macOS integration tests |
| 2 | 78ced090 | lib partition/classifier, generate_profile ordering |
| 3 | 099acc09 | CLI deny emitter, bypass, escaper unification, mirrors, D-11 characterization |

## RED list (pre-implementation, host-run on Windows, assertion failures)

Lib (`cargo test -p nono-sandbox --lib sandbox::seatbelt_rules::`): FAILED `is_network_platform_rule_classifies`, `partition_preserves_relative_order_within_each_class`, `generate_profile_marker_order_is_pinned` (the Task 1 stub placed the third marker before the network section so the order test failed on position). 4 escaper corpus tests were green at RED: they pin behaviour of the moved-verbatim lib escaper, which already escaped the quote (RED exception).

CLI (`policy::tests::`, 10 failed on assertion): `emit_macos_deny_directory_uses_subpath_network_rule`, `emit_macos_deny_missing_target_uses_subpath_network_rule`, `deny_leaf_rule_mirrors`, `socket_bypass_intersection_includes_covered_grant`, `..._excludes_unrelated_bypass`, `..._excludes_group_sourced_grant`, `..._bind_rule_only_for_connect_bind`, `socket_bypass_dir_children_uses_escaped_regex`, `escape_seatbelt_regex_corpus`, `capability_ext_has_no_private_regex_escaper`.

RED exceptions (green at RED, by design): `emit_macos_deny_regular_file_uses_path_network_rule` (leaf behaviour already correct), `proxy_runtime::tests::spiffe_deny_is_exact_path` (D-11, ALREADY SAFE characterization), `protected_paths::tests::deny_rules_for_directory_include_recursive_network_deny` was authored with the implementation (characterization of the delegated emitter).

The two "excludes" bypass tests were first written vacuous (an always-empty stub passed them); they were rewritten with a positive control so they are RED against an empty implementation.

## Compile-only list (NOT run on this host)

- macOS: `filesystem_directory_deny_blocks_nested_unix_socket_connect_on_macos`, `filesystem_deny_bypass_reallows_granted_control_socket_on_macos` (tests/socket_access_run.rs, macOS + python3), `test_generate_profile_socket_deny_and_bypass_follow_socket_grant`, `test_generate_profile_non_network_platform_rule_stays_before_network_section` (macos.rs), `test_apply_deny_overrides_reopens_explicit_unix_socket` (policy.rs), the migrated `test_regex_escape_path_*` (capability_ext.rs), and the pre-existing macOS-gated lib tests.
- Unix-only (not compiled on Windows, compiled by the cross gates): `emit_macos_deny_unix_socket_leaf_uses_path_network_rule`. It compiled under both cross gates but was not run.
- Runtime result of the two macOS integration tests is an OUTSTANDING HUMAN-UAT item (D-06). Not verified.

## Verification run (Windows host)

- `cargo test -p nono-sandbox --lib sandbox::seatbelt_rules::` 9 passed.
- `cargo test -p nono-sandbox-cli --bin nono policy::tests::` 133 passed (selectors for emit_macos_deny 3, deny_leaf_rule_mirrors 1, socket_bypass_intersection 4, escape_seatbelt_regex_corpus 1, protected_paths deny test 1, spiffe_deny_is_exact_path 1 each ran >= 1 test).
- `cargo fmt --all -- --check` clean; Windows-host clippy on nono-sandbox lib+tests and the nono bin clean.
- Not run: the full `--bin nono` suite (windows baseline failures are pre-existing and untouched).

### Cross gates (both with `--all-targets --keep-going`; SDKROOT unset)

- `cross clippy --workspace --all-targets --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: exit 101, only errors are the 3 documented `boundary_pointer_banner.rs` dead-code errors (`nono_bin`, `combined_output`, `POINTER_TEXT`); tail: `error: could not compile nono-sandbox-cli (test "boundary_pointer_banner") due to 3 previous errors`.
- `cargo-zigbuild clippy --workspace --all-targets --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used`: identical result, same 3 errors only. This compiles the macOS-only code and tests but runs nothing.
- A first darwin run caught a real defect that Windows could not: a test-only `% 2 == 0` flagged by `manual_is_multiple_of`, and `socket_bypass_intersection` was dead on the macOS build until the emitter used it. Both fixed structurally.

## Deviations from Plan

**1. [Rule 3 - blocking] `socket_bypass_intersection` wired into the emitter.** The plan's stub-plus-test layout left it dead in the darwin bin build under `-D warnings`. The emitter now takes its grant list from the intersection, a real use (no `allow(dead_code)`).

**2. [Rule 1 - test portability] Bypass tests canonicalize their inputs.** On the Windows host `UnixSocketCapability.resolved` is a verbatim `\\?\` path; production already passes canonical bypass paths (`apply_deny_overrides`), so tests do too via a `canon` helper.

**3. Bypass narrowing follows upstream shape rather than "cap shape".** A bypass narrower than a DirSubtree grant re-allows only the bypass subtree (least privilege); an escaper-backed `regex` form is used for DirChildren grants.

**4. Bypass error variant.** `escape_seatbelt_regex_path` returns `NonoError::SandboxInit` (names the character and the entry, D-02).

Behaviour changes worth knowing: file filters for deny and bypass now use `exists && !is_dir` (so a socket node gets `literal` instead of `subpath`), and `protected_paths::emit_deny_rules_for_path` now also emits the network deny and uses `literal` for leaves. `emit_protected_root_deny_rules` is still unwired (D-16, DEFER): protected roots do NOT block sockets.

## Known Stubs

None.

## Threat Flags

None beyond the plan's threat model. T-124-01-01..04 and -06 are mitigated in code and host-tested; T-124-01-02 and -03 runtime proof on macOS is outstanding (HUMAN-UAT); T-124-01-05 accepted (D-16). Perturbation proofs are produced by plan 07 and were not run here.

## Self-Check: PASSED

Files and commits (147dde51, 78ced090, 099acc09) verified present; STATE.md and ROADMAP.md untouched; `.planning/NONO_AGENT_RUNTIME_CHARTER_v0.1.md` left untracked.
