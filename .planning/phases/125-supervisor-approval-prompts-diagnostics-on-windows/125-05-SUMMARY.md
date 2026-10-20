---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
plan: 05
requirements: [APPR-04]
key-files:
  modified:
    - crates/nono-cli/src/why_runtime.rs
    - crates/nono-cli/src/sandbox_state.rs
    - crates/nono-cli/src/query_ext.rs
    - crates/nono-cli/src/cli.rs
    - crates/nono-cli/src/execution_runtime.rs
    - crates/nono-cli/src/launch_runtime.rs
    - crates/nono-cli/src/sandbox_prepare.rs
    - crates/nono-cli/src/proxy_runtime.rs
    - crates/nono-cli/src/main.rs
---

# Phase 125 Plan 05: why fidelity bundle (#1554, #1556, #1751) Summary

`nono why` no longer reports ALLOWED because of a swallowed profile error, a missing deny-path model, or an AllowAll arm that ignores domain lists; `why` gains `--allow-domain` / `--deny-domain`.

## Commits

- fdb48d28 `test(125): add red tests for why fidelity bundle`
- 212614d9 `fix(125): why honours deny paths, allow-deny domains and surfaces profile errors`

## What changed

- #1554: `resolve_allowed_domains` (now a thin wrapper over `resolve_allowed_domains_with(policy_json, profile)`) propagates `load_network_policy` and `resolve_network_profile` errors with `?`; the raw-allow-list fallback is gone.
- #1556: `SandboxState.deny_paths` (serde default, skipped when empty), `from_caps_with_denies` (the real constructor; `from_caps` is `cfg(test)` and delegates), `deny_paths_as_paths`, `WhyContext.deny_paths`, `matching_deny_path` (component compare via `Path::starts_with` on `try_canonicalize`d paths, longest match), `deny_verdict` short-circuit before `query_path`. Plumbing: `PreparedSandbox.deny_paths` -> `ExecutionFlags.deny_paths` -> `write_capability_state_file`.
- #1751 remainder: `ProxyOnly` arm body extracted into `query_domain_filter`; the `AllowAll` arm calls the same function when either list is non-empty (empty/empty stays Allowed). One evaluation (port-aware `check_name`, so `host:port` then bare) for both modes. Explicit deny hits report `domain_deny` with no `--allow-domain` suggestion; allowlist misses stay `proxy_filtered` and still go through `allow_domain_suggestion` (`is_shell_safe_hostname`). No new suggestion site, so `SUGGESTION_SITES` needed no new entry; `suggestion_sites_are_guarded` passes.
- `WhyArgs`: `--allow-domain` (`allow_proxy`), `--deny-domain` (`deny_proxy`), merged into the profile / `--self` state lists (group expansion via the existing expanders; load failures fatal).

## RED list (assertion failures before the fix, commit fdb48d28)

- FAILED: `why_runtime::tests::unknown_network_profile_is_an_error`, `broken_network_policy_is_an_error`, `matching_deny_path_exact_and_child`, `filesystem_deny_short_circuits_before_query_path`; `sandbox_state::domain_endpoint_state_tests::deny_paths_round_trip`, `from_caps_with_denies_records_paths`; `query_ext::tests::allow_all_honours_denied_domains`, `allow_all_honours_allowed_domain_list`, `deny_domain_host_port_then_bare`; `cli::parser_tests::why_accepts_allow_and_deny_domain_flags`.
- Green by design pre-fix (regression guards): `matching_deny_path_sibling_not_matched` (stub returns None), `known_network_profile_still_resolves`, `deny_paths_omitted_when_empty` (field already skip-serialised in the stub).
- Not added: an end-to-end test that `flags.deny_paths` reaches the written state file (covered by compile-time plumbing plus the round-trip test only).

## Test results

- `why_runtime::tests::` 6 passed; `deny_paths_` 2; `from_caps_with_denies` 1; `query_ext::tests::allow_all` 2; `query_ext::tests::deny_domain` 1; `suggestion_sites_are_guarded` 1; `why_accepts` 1; `query_ext::tests::` 47; `sandbox_state::` 12.
- Full Windows `cargo test -p nono-sandbox-cli --bin nono`: 2059 passed, 9 failed, 2 ignored. Failures are exactly the baseline 9: audit_session x1 (`discover_sessions_does_not_warn_when_legacy_audit_root_is_empty`), config x6, `labels_guard::...non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap`, `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`. No regression.
- `cross test ... why_runtime::tests:: --target x86_64-unknown-linux-gnu`: 6 passed, exit 0.
- `cargo test -p nono-sandbox --lib` not run: core was not touched.

## Perturbation proof

The RED run is the perturbation for the three defects (stubbed behaviour = old behaviour fails each test). No separate post-fix perturbation was run for the D-04 table beyond that.

## Gate tails

- `cargo fmt --all -- --check`: clean. Host `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: clean (after fixing needless-borrow and type-complexity lints in my own code).
- linux-gnu cross clippy: exit 101, only `boundary_pointer_banner.rs` `nono_bin` (:38), `combined_output` (:43), `POINTER_TEXT` (:49) + "could not compile ... due to 3 previous errors" (accepted baseline).
- apple-darwin cargo-zigbuild clippy (SDKROOT unset): identical 3 errors, nothing else.
- `docker ps` after runs: only moby/buildkit infra, no orphaned cross container.

## Deviations

- `tests/why_deny.rs` integration file: SKIP (not ported; the unit tests cover matching and short-circuit portably).
- Added test-only `deny_paths: Vec::new()` to 8 `PreparedSandbox` initialisers in `proxy_runtime.rs` and `main.rs` (required by the new field; Rule 3).
- ProxyOnly arm refactored into a shared function (D-04); the plan said to add a branch to AllowAll, this does it without duplicating the arm. ProxyOnly deny hits now report `domain_deny` instead of `proxy_filtered` (no existing test depended on it).
- Source files are CRLF in the Windows working copy; git normalises to LF.

## Notes for operator / downstream

- Phase 126 WPATH-03: Windows deny matching keeps fork semantics (case-sensitive component compare after `try_canonicalize`, verbatim-prefix sensitive); a missed match only over-reports ALLOWED for exotic spellings of a denied path (T-125-05-04, accepted). Comment in `matching_deny_path` names WPATH-03.
- Behaviour change: a profile naming an unknown `network_profile` now makes `nono why --profile` fail instead of reporting against the raw allow list.
- `--deny-domain` on `why` does not enforce the run-side "deny-only rejected" rule; it only evaluates.

## Self-Check: PASSED

Commits fdb48d28 and 212614d9 exist; SUMMARY written; STATE.md/ROADMAP.md untouched.
