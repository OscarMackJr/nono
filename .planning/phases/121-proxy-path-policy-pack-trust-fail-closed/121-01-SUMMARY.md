---
phase: 121-proxy-path-policy-pack-trust-fail-closed
plan: 01
subsystem: pack-trust
tags: [pack-trust, sigstore, fail-closed, nono-cli]
requires: []
provides:
  - "coverage-invariant verify_stored_bundles (non-crypto pre-pass, then crypto pass)"
  - "pub(crate) verify_pack_trust shared entry point (for plan 07 groups.json)"
affects: [crates/nono-cli/src/profile_runtime.rs]
key-files:
  modified: [crates/nono-cli/src/profile_runtime.rs]
decisions:
  - "Hook-attribution check in verify_profile_packs now runs before hash+bundle verification so verify_pack_trust has a non-test caller (no dead_code allow)"
requirements-completed: [UPSEC-01]
duration: ~1h
completed: 2026-10-15
---

# Phase 121 Plan 01: Pack-trust fail-closed Summary

Installed-pack verification now fails closed: missing-path entries error instead of being skipped, every lockfile artifact plus package.json needs exactly one bundle entry, and the hashed file, the signer-checked file and the loaded file are one read of one path.

## Commits
- bdd152f3 `test(121-01)`: ten negative tests (RED)
- 7a51661c `fix(121-01)`: coverage invariant, binding, shared verifier (GREEN)

## Red-first evidence (unchanged code, bdd152f3)
Command: `cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_stored_bundles_` -> `running 10 tests`, exit 101, `1 passed; 9 failed`.
FAILED (nine, by assertion; the empty-bundle test panicked on `expect_err` because the old code returned Ok):
- verify_stored_bundles_rejects_entry_with_unresolvable_installed_path (old code `continue`d, no "points at a missing path")
- verify_stored_bundles_rejects_empty_bundle_for_locked_artifacts (Ok)
- verify_stored_bundles_rejects_locked_artifact_without_bundle_entry
- verify_stored_bundles_rejects_duplicate_bundle_entries
- verify_stored_bundles_rejects_entry_not_in_lockfile
- verify_stored_bundles_rejects_installed_path_that_differs_from_artifact
- verify_stored_bundles_rejects_entry_digest_that_differs_from_file_bytes
- verify_stored_bundles_requires_package_json_entry
- verify_stored_bundles_rejects_bad_entry_listed_last
  (the non-empty cases failed with the old text `Trust verification failed for package.json.bundle: failed to parse bundle: ... missing field verificationMaterial`)
Green on both sides (ordering guard): verify_stored_bundles_rejects_unsafe_installed_path_before_existence_check.

## Green
`cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_` -> `running 12 tests`, `12 passed; 0 failed` (10 new + 2 pre-existing).

## Gates
| Gate | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` | exit 0 |
| `cross clippy --workspace --target x86_64-unknown-linux-gnu ...` (Docker 29.7.2) | exit 0 |
| `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin ...` (SDKROOT unset) | exit 0 |

## Deviations from Plan
1. [Rule 3] Ordering-guard fixture lists the unsafe entry before package.json. With package.json first, the old code failed at bundle parse on that entry before reaching the unsafe path, so the guard was not green on the unchanged code as the plan requires.
2. [Rule 3] To give `verify_pack_trust` a non-test caller (a `#[allow(dead_code)]` is forbidden, and a test-only caller does not silence the non-test warning), `verify_profile_packs` now runs the session-hook attribution check first, then calls `verify_pack_trust` (hashes, then bundle). Previously the hook check ran between hashing and the bundle checks. Only the precedence of simultaneous errors changes; each check is unchanged.
3. Error texts for the binding check ("does not match artifact") and the digest checks were chosen in Task 2 as the plan allowed.

## Risks / notes
- Assumption A1 (research): binding `installed_path` to the artifact key. In `update_lockfile` the lock key is the download filename while the bundle `installed_path` is `profiles/<install_as>.json`, `hooks/<file>`, etc. Packs whose manifest path differs from the installed layout already fail the pre-existing hash loop ("missing artifact"), so no working pack is newly broken, but this is reasoned from code, not tested against a registry pack.
- Older installs without a package.json bundle entry now require `nono pull <ref> --force` (D-23).
- No signed-pack fixture exists; the positive path (a genuinely signed pack still loads) is a manual-UAT carry-forward for plan 10 VERIFICATION.
- No new files hit the `Known Stubs` or threat-flag criteria. STATE.md and ROADMAP.md untouched.

## Self-Check: PASSED
profile_runtime.rs modified; commits bdd152f3 and 7a51661c exist.
