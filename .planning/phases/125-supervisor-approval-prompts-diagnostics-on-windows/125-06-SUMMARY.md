---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
plan: 06
requirements: [APPR-02]
key-files:
  created: [crates/nono-cli/src/request_ids.rs]
  modified:
    - crates/nono-cli/src/main.rs
    - crates/nono-cli/src/exec_strategy.rs
    - crates/nono-cli/src/exec_strategy_windows/supervisor.rs
    - crates/nono-cli/src/open_url_runtime.rs
    - crates/nono/src/supervisor/aipc_sdk.rs
    - crates/nono/src/supervisor/mod.rs
---

# Phase 125 Plan 06: shared replay cache and request id uniqueness Summary

One always-compiled `request_ids::check_and_record` now bounds the replay cache at 4096 on both Unix and Windows (full cache denies new ids, never inserts), `nono::supervisor::generate_request_id` is public and cross-platform, and open-url ids are random.

## Commits
- f7c676e9 test(125): add red tests for the shared replay cache and request id uniqueness
- adbff575 fix(125): cap the windows replay cache and share one replay helper
- 1b4ff5a6 fix(125): drop orphaned cap doc comment left by the shared replay helper

## RED list (failing on assertion pre-fix)
- request_ids::tests::duplicate_denied, cap_denies_new_without_insert, dispatchers_use_shared_helper (stub returned Ok)
- exec_strategy::supervisor::capability_handler_tests::replay_cache_cap_denies (backend was consulted, left 1 vs 0)
- open_url_runtime::tests::open_url_request_ids_are_random (linux container: "url-815" == "url-815")

## ALREADY SAFE characterizations (explicit RED exception)
- aipc_sdk::tests::request_ids_unique_under_concurrency (8x1000, host and linux container)
- exec_strategy::tests::unique_request_id_unique_under_concurrency (linux container)
- D-11 proxy: `grep endpoint_approval_request_id -r crates` prints nothing (no id minted by the fork proxy endpoint approval path); recorded as a grep assertion, not a test.
- Perturbation (constant id) for the two concurrency tests is deferred to plan 10, as the plan states. Not run here.

## Test results
- request_ids::tests + capability_handler_tests (host): 52 passed, 0 failed
- `-p nono-sandbox --lib`: 963 passed, 0 failed; `supervisor::` 67 passed
- cross test (linux): request_ids/open_url/unique_request_id 5 passed; `-p nono-sandbox --lib supervisor::aipc_sdk` 8 passed
- Full `cargo test -p nono-sandbox-cli --bin nono` (Windows): 2063 passed, 9 failed, 2 ignored. Failures equal the baseline exactly: audit_session::tests::discover_sessions_does_not_warn_when_legacy_audit_root_is_empty; config x6 (nono_home_dir_falls_through_when_unset, nono_home_dir_rejects_non_absolute_override, nono_home_dir_returns_override_when_set, test_validated_home_falls_back_to_userprofile, test_validated_home_ignores_non_absolute_home_when_userprofile_exists, user_state_dir_uses_localappdata_on_windows); exec_strategy::labels_guard::tests::non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap; profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name.

## Perturbation proofs
- cap/duplicate/mirror tests and the Windows cap test failed against the Ok-stub helper (that is the RED run above), so each can fail. The mirror scan also asserts the positive `request_ids::check_and_record` call, so it fails on a dispatcher that drops the helper.
- Bound proof: cap_denies_new_without_insert asserts set length stays 4096 and the new id is not inserted; replay_cache_cap_denies asserts the same on the Windows dispatcher with the audit entry still written.

## Gates
- `cargo fmt --all -- --check`: clean. Host `cargo clippy --workspace --all-targets -D warnings -D clippy::unwrap_used`: clean.
- `cross clippy ... x86_64-unknown-linux-gnu` and `cargo-zigbuild clippy ... x86_64-apple-darwin` (SDKROOT unset): only the 3 baseline dead-code errors in tests/boundary_pointer_banner.rs (nono_bin, combined_output, POINTER_TEXT).
- docker ps afterwards: only the buildx buildkitd container (cross builder), no orphaned test container.

## Deviations
- [Rule 1] The first cross clippy run caught an orphaned `/// Hard cap on request IDs...` doc comment (clippy::empty_line_after_doc_comments) left after deleting the Unix constant; removed in 1b4ff5a6 and both cross gates re-run. A Windows host build is blind to it (the const sits in Unix-only code), which is the CLAUDE.md cross-target rule at work.
- Task 1/2 acceptance for `exec_strategy.rs` tests: `unique_request_id` test is cfg(linux) as planned.

## Notes for operator review
- D-12c is hygiene, not a security fix: Unix OpenUrl never consults the replay set. nono-cli Cargo.toml untouched.
- D-29 ordering kept: id is recorded before the session token check on both platforms (unauthenticated cap-fill is deny-only DoS, never a grant; pipe DACL limits peers). Windows cap-full denial still writes AuditEntry and ledger event (warn-and-continue).
- Windows denial reason strings are now the helper's, byte-identical to the previous duplicate text.

## Self-Check: PASSED
