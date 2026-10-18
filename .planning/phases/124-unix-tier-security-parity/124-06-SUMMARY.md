---
phase: 124-unix-tier-security-parity
plan: 06
subsystem: sandbox-macos-seatbelt
tags: [seatbelt, keychain, atomic-write, unlink, UNIXP-03]
requires: [124-01, 124-03]
provides:
  - seatbelt_rules::fs_cap_counts_as_explicit_keychain_access (cfg-free keychain coverage predicate)
  - policy::{keychain_exception_cap_matches, atomic_temp_write_rule, atomic_temp_unlink_rule}
affects: [124-07 (perturbation proofs)]
key-files:
  modified:
    - crates/nono/src/sandbox/seatbelt_rules.rs
    - crates/nono/src/sandbox/macos.rs
    - crates/nono-cli/src/policy.rs
    - crates/nono-cli/src/capability_ext.rs
key-decisions:
  - "Keychain rule is one predicate in two mirrors (lib and CLI); a shared test table asserts agreement and a source scan asserts is_user_intent at each"
  - "apply_macos_keychain_db_exception now iterates candidate DB paths and emits the allow for the DB path itself, so a covering user directory grant works"
  - "No regex dev-dependency: the hex-suffix test uses a test-local matcher plus an assertion on the literal regex text"
requirements-completed: [UNIXP-03]
completed: 2026-10-18
---

# Phase 124 Plan 06: macOS keychain deny, atomic temp rules, unlink Summary

Group-sourced capabilities no longer reopen the macOS keychain DB, a user directory grant covering the DB now counts, atomic-write temp rules match hex suffixes and grant `file-read-metadata`, the rule is registered at all four CLI file-grant sites, and unlink of the temp files is allowed. Host-verified on the pure logic only; macOS runtime behaviour is NOT verified.

## Commits

| Task | Commit | Description |
|------|--------|-------------|
| 1 (RED) | 68fde992 | stubs, shared keychain table, atomic temp tests, call-site scan |
| 2 | c8ae2b6c | #1539 both mirrors, #1637 rule + four call sites, #1657 unlink half |

## RED list (Windows host, assertion failures before implementation)

- Lib `sandbox::seatbelt_rules::tests::keychain_predicate*`: 4 of 4 FAILED.
- CLI: `keychain_exception_predicate_agrees_with_lib`, `keychain_sites_reference_is_user_intent`, `atomic_temp_write_rule_matches_hex_suffix`, `atomic_temp_unlink_rule_covers_temp_names`, `capability_ext::tests::atomic_write_rule_sites_are_all_wired` FAILED.
- RED exceptions (green at RED): `atomic_temp_write_rule_escapes_quote_and_rejects_control` (the plan-01 escaper already behaved), `no_second_private_regex_escaper` (guard). The latter first failed because plan 01's own test text contains the needle; it now scans only the production slice.
- `cli_file_grant_sites_register_atomic_write_rule` is macOS-only: compile-only.

## Verification (Windows host)

- `cargo test -p nono-sandbox --lib sandbox::seatbelt_rules::`: 13 passed.
- `cargo test -p nono-sandbox-cli --bin nono -- policy::tests:: capability_ext::tests::`: 189 passed, 0 failed (before this plan's RED tests the same selector set was 188 + the red ones).
- `policy::tests::atomic_temp` plus `keychain_exception_predicate_agrees`: 4 passed.
- `cargo fmt --all -- --check`: clean.
- Old decimal assertion removed: `grep -n "tmp.*[0-9]+" capability_ext.rs` now shows only the `[0-9a-f]+` assertion (line ~3099) and no producer text (the producer moved to policy.rs).
- `grep -rn "prepare_claude_json_redirect\|initialize_claude_json" crates/` prints nothing; `git diff --stat -- bindings/c` prints nothing.

### Cross gates (both `--all-targets --keep-going`, SDKROOT unset)

- Linux (`cross clippy ... x86_64-unknown-linux-gnu`) and darwin (`cargo-zigbuild clippy ... x86_64-apple-darwin`): only the 3 baseline `boundary_pointer_banner.rs` errors (`nono_bin`, `combined_output`, `POINTER_TEXT`); tail: `error: could not compile nono-sandbox-cli (test "boundary_pointer_banner") due to 3 previous errors`. The darwin run compiles the macOS-only code and tests but runs nothing.

## Compile-only / HUMAN-UAT (not verified)

On a Mac:
- `cargo test -p nono-sandbox-cli --bin nono capability_ext::tests::` (updated `test_atomic_write_rule_*`, new `cli_file_grant_sites_register_atomic_write_rule`) and `policy::tests::` macOS-gated tests.
- Keychain behaviour: with `deny_keychains_macos` active, a group-sourced `claude_code_macos` grant must not read the login keychain DB; `--read-file`/`--read` of `~/Library/Keychains` must.
- A `"`-containing path accepted by the real Seatbelt parser (escaper corpus is tested as text only).
- A hex-suffixed temp file (`.claude.json.tmp.10121.9d049ca368db`) create, stat, rename and unlink under a real sandbox.

## Deviations from Plan

None in scope. Notes: `apply_macos_keychain_db_exception` keeps its existing read-access filter (Read/ReadWrite) in addition to the predicate; the lib predicate has no access filter (as before). `atomic_temp_write_rule` is gated `cfg(any(macos, test))`. The unlink rule is emitted for file grants with Write/ReadWrite access only (all file grants in that loop), including `--write-file`/profile writes, not only those that received the atomic-write rule.

## Known Stubs

None.

## Threat Flags

None. T-124-06-01..03 and -05 mitigated in code with host tests; perturbation proofs are plan 07's and were not run here. T-124-06-06 accepted (macOS runtime unverified).

## Self-Check: PASSED (not security evidence)

Commits 68fde992 and c8ae2b6c present; STATE.md and ROADMAP.md untouched; charter file left untracked.
