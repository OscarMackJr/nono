---
status: partial
phase: 124-unix-tier-security-parity
source: [124-01-SUMMARY.md through 124-07-SUMMARY.md, 124-PERTURBATION-EVIDENCE.md, 124-UNIXP03-DISPOSITIONS.md, 124-REVIEW.md, 124-REVIEW-FIX.md, 124-VERIFICATION.md]
started: 2026-10-18T00:00:00Z
updated: 2026-10-19T00:00:00Z
---

## Current Test

[awaiting human testing on a Mac / real Linux hosts]

None of the checks below ran on the Windows development host. The macOS code was compiled and clippy-checked with cargo-zigbuild for apple-darwin, and nothing was executed. Success criterion 1 (a directory deny blocks Unix-socket connects beneath it on macOS) is therefore compiled but UNVERIFIED at runtime (D-06). Every row is OUTSTANDING.

Push hold: the GHSA-9r8q push hold is still active. Do not push this branch to obtain macOS CI. Run these on a Mac that has a local checkout of the branch.

## Tests

| # | Check | Command / steps (on a Mac) | Source plan | Status |
|---|-------|----------------------------|-------------|--------|
| 1 | UNIXP-01 SC1: a connect to a Unix socket under a `filesystem.deny` directory is refused | `cargo test -p nono-sandbox-cli --test socket_access_run filesystem_directory_deny` (needs python3; test `filesystem_directory_deny_blocks_nested_unix_socket_connect_on_macos`) | 124-01 | OUTSTANDING |
| 2 | A granted control socket is re-allowed through `bypass_protection` while the rest of the denied directory stays blocked | Same file: `filesystem_deny_bypass_reallows_granted_control_socket_on_macos`; also `cargo test -p nono-sandbox-cli --bin nono policy::tests::test_apply_deny_overrides_reopens_explicit_unix_socket` | 124-01 | OUTSTANDING |
| 3 | `generate_profile` ordering and text: network platform rules after the network section, non-network platform rules before it, socket deny and bypass follow the socket grant | `cargo test -p nono-sandbox --lib sandbox::macos::tests::` (includes `test_generate_profile_socket_deny_and_bypass_follow_socket_grant`, `test_generate_profile_non_network_platform_rule_stays_before_network_section`) | 124-01, 124-07 | OUTSTANDING |
| 4 | A path containing a double quote is rejected or matched literally by the real Seatbelt parser, never parsed as new s-expressions (the escaper corpus is tested as text only) | Build a profile with a granted and a denied path containing `"` and run `sandbox-exec -f <profile> /usr/bin/true`; confirm either an error naming the character or a literal match | 124-01, 124-06 | OUTSTANDING |
| 5 | Keychain: a group-sourced capability does not reopen the login keychain DB; a user `--read` / `--read-file` of `~/Library/Keychains` (or a covering directory) counts and does | With `deny_keychains_macos` active, run a `claude_code_macos`-profile command reading the login keychain DB (expect denied), then repeat with an explicit user grant (expect allowed). Also a sibling directory whose name starts with the keychain directory name must not count | 124-06 | OUTSTANDING |
| 6 | Hex-suffixed atomic-write temp file (`.claude.json.tmp.10121.9d049ca368db`) can be created, stat-ed, renamed and unlinked under a real sandbox with a file grant | Run under `nono run --write-file <file>` and perform create, stat, rename, unlink on the temp name | 124-06 | OUTSTANDING |
| 6b | macOS run of the migrated and new capability_ext tests: migrated `test_regex_escape_path_*`, hex-class `test_atomic_write_rule_*`, `cli_file_grant_sites_register_atomic_write_rule` | `cargo test -p nono-sandbox-cli --bin nono capability_ext::tests::` and `policy::tests::` | 124-06, 124-07 | OUTSTANDING |
| 7 | Optional: `NATIVE_AUDIT_ARCH` for aarch64 is correct at runtime | On aarch64 Linux (or qemu): `cargo test -p nono-sandbox --lib sandbox::linux::tests::arch_guard`, then run a sandboxed command | 124-02 | OUTSTANDING |
| 8 | A real 32-bit (i386 via int 0x80 / socketcall) and x32 process is stopped by the seccomp arch guard. Current evidence is the test-only BPF interpreter over the exact filter bytes, not the kernel | On an x86_64 Linux host with ia32 emulation: run a static 32-bit binary and an x32-ABI binary under `nono run --block-net`; expect EPERM/EACCES per the mismatch table | 124-02, 124-07 | OUTSTANDING |
| 9 | A real ProxyOnly child under the kernel seccomp notifier connects to an `--open-port` localhost port and is refused for an external host | Linux, `nono run` with a proxy profile and `--open-port 3000`; connect to 127.0.0.1:3000 (allowed) and to an external IP (denied). Current evidence is decision-function unit tests | 124-05 | OUTSTANDING |
| 10 | The three fork-based seccomp tests that self-skip (`install_seccomp_proxy_filter(false)` users) actually run rather than report success-by-skip | On a Linux host with seccomp available (not the cross container): `cargo test -p nono-sandbox --lib sandbox::linux::tests::` and confirm the sentinel is not the skip path | 124-02, 124-07 | OUTSTANDING |
| 11 | The three capability_ext tests with no container mutation that kills them (`dynamic_token_snapshot_independent_of_list_order`, `dynamic_token_hooks_path_dropped_when_origin_writable`, `dynamic_token_hooks_path_kept_when_origin_not_writable`) are exercised by a perturbation of the capability_ext wiring | Manual perturbation on Linux or macOS: build the write-scope snapshot with an empty `HookWriteScope`, expect the first two red | 124-07 | OUTSTANDING |
| 12 | `exec_strategy` `reconnect_survival` and the isolated-subprocess tests that self-skip in the container actually run | Linux host with a writable state dir: `cargo test -p nono-sandbox-cli --bin nono exec_strategy::` | 124-05 | OUTSTANDING |
| 13 | Review fix CR-01: `@git:*` values are read from NUL-delimited `git config -z` records, so a config value containing a newline cannot forge another entry's scope or origin, and a malformed stream grants nothing | Review commit 7e69b6be. On Linux and macOS: `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::tests::real_git_forged_scope_line_in_value_yields_no_grant`, then a real `nono run` in a repo whose local config sets a multi-line value; confirm no extra grant appears in `--dry-run` output | 124-REVIEW-FIX | OUTSTANDING |
| 14 | Review fix WR-01: `@git:toplevel` is withheld from grants when `core.worktree` redirects it outside the workdir repo, and kept in deny lists | Review commit eadfe722. `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::tests::real_git_core_worktree_redirect_of_toplevel_is_dropped` on Linux and macOS, plus a `--dry-run` with a redirecting `core.worktree` | 124-REVIEW-FIX | OUTSTANDING |
| 15 | OPERATOR DECISION, WR-02 (not a test): i386 and x32 `openat` calls are ALLOWed past the openat-notify filter on arch mismatch (D-17), so supervisor-side trust and elevation decisions are not made for them; Landlock still enforces the filesystem allow-list. This existed before the phase | Decide: accept as a residual, or return KILL/ERRNO on arch mismatch while trust interception is active (reverses D-17). See 124-REVIEW.md WR-02 | 124-REVIEW | RESOLVED 2026-10-19: operator accepted as a residual; D-17 stands (no KILL/ERRNO on arch mismatch) |

## Summary

total: 16
verified: 0
outstanding: 15
open_decisions: 0
issues: 0

## Gaps

- Protected roots do not block Unix-socket connects (`emit_protected_root_deny_rules` is unwired, D-16 DEFER). This is not a UAT item; it is recorded in 124-UNIXP03-DISPOSITIONS.md Follow-ups.
