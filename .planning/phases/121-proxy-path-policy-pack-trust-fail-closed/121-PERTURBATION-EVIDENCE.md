# Phase 121 Perturbation Evidence (proxy crate)

Plan 121-09. Scope: `crates/nono-proxy` (package `nono-sandbox-proxy`). Plan 10 appends the pack-trust section.

## Protocol

- Preflight: `git status --porcelain crates/` printed nothing before every row (a driver script aborted otherwise).
- One scratch edit in one file per row, located by symbol. Tests run, red names captured, then `git checkout -- <that file>`, then `git status --porcelain crates/` re-checked.
- Every row below ends "restored": the post-restore status was empty (0 lines) in every case. No perturbation was committed.
- Rows 1-10 selector: `cargo test -p nono-sandbox-proxy --lib -- config::endpoint_regression config::tests reverse::` (205 tests, >=1 run each row). Rows 11-23: the full `cargo test -p nono-sandbox-proxy --lib` (415 tests run each row, so no 0-test false green).
- Test names containing an advisory-id prefix are written here as `<pfx>_...` (public-repo rule); the real names are in the source.
- `corpus_*` = `config::endpoint_regression::*`.
- Row 7 first attempt hit a transient linker failure (`link.exe` exit 1104, host AV/file lock), nothing ran; it was re-run unchanged and recorded below. The flaky `wr02_audit_reason_lacks_phantom` flipped only in row 18b, where it is an expected red (the redaction control was removed); it passed in the final clean run.

## Path normalization / ambiguity / star (config.rs)

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `resolve_dot_segments`: `..` arm pushes instead of pops | 10 red: corpus_matches_literal_verdicts_on_evaluate, corpus_matches_literal_verdicts_on_is_allowed, explicit_deny_sees_through_dot_segments, tests::<pfx>_above_root_escape_denied_at_both_sites, tests::<pfx>_dot_segments_stage1_evaluate, tests::<pfx>_dot_segments_stage1_is_allowed, tests::<pfx>_normalize_path_clamps_traversal_above_root, tests::<pfx>_normalize_path_collapses_dot_segments, tests::<pfx>_path_is_ambiguous_flags_above_root_escape, tests::wr01_normalize_path_does_not_truncate_at_fragment | restored |
| 2 | `path_is_ambiguous`: early raw `%2e`/`%2f` return dropped | 10 red: corpus_matches_literal_verdicts_on_evaluate, ..._on_is_allowed, explicit_ambiguity_denial_fires_with_allow_list, explicit_ambiguity_denial_fires_with_deny_list_only, explicit_default_approve_requires_l7_so_ambiguity_is_denied, tests::<pfx>_endpoint_policy_denies_path_parameter_traversal, tests::<pfx>_endpoint_rules_reject_ambiguous_paths, tests::<pfx>_path_is_ambiguous_flags_upstream_divergent_paths, tests::wr03_url_path_rejects_path_shaping_pattern, tests::wr03_url_path_rejects_path_shaping_replacement | restored |
| 3 | `path_is_ambiguous`: decoded `;` / `\` / `%` / `#` / control arm made always-false | 9 red: corpus_matches_literal_verdicts_on_evaluate, ..._on_is_allowed, tests::<pfx>_endpoint_policy_denies_path_parameter_traversal, tests::<pfx>_endpoint_rules_reject_ambiguous_paths, tests::<pfx>_fragment_delimiter_is_ambiguous, tests::<pfx>_path_is_ambiguous_flags_upstream_divergent_paths, tests::wr03_url_path_rejects_path_shaping_pattern, tests::wr03_url_path_rejects_path_shaping_replacement, reverse::tests::<pfx>_gate_denies_exploit_paths_and_never_forwards | restored |
| 4 | `path_is_ambiguous`: final above-root `resolve_dot_segments(..).1` replaced by `false` | 5 red: corpus_matches_literal_verdicts_on_evaluate, ..._on_is_allowed, tests::<pfx>_above_root_escape_denied_at_both_sites, tests::<pfx>_path_is_ambiguous_flags_above_root_escape, reverse::tests::<pfx>_gate_denies_above_root_escape_incl_base_path_upstream | restored |
| 5 | `path_is_ambiguous`: raw `#` check (before query split) disabled | 3 red: corpus_matches_literal_verdicts_on_evaluate, ..._on_is_allowed, tests::<pfx>_fragment_delimiter_is_ambiguous | restored |
| 6 | `path_is_ambiguous`: `c == '#'` dropped from the decoded arm | 3 red: corpus_matches_literal_verdicts_on_evaluate, ..._on_is_allowed, tests::<pfx>_fragment_delimiter_is_ambiguous | restored |
| 7 | `path_is_ambiguous`: `has_dotdot && has_interior_empty` return dropped (re-run after link flake) | 3 red: corpus_matches_literal_verdicts_on_evaluate, ..._on_is_allowed, tests::wr01_ambiguous_interior_empty_with_dotdot | restored |
| 8 | `CompiledEndpointRules::compile`: `literal_separator(true)` removed (only) | 3 red: corpus_evaluators_agree_on_every_row, corpus_matches_literal_verdicts_on_is_allowed, tests::<pfx>_single_wildcard_rejects_multi_segment | restored |
| 9 | `compile_policy_rules`: `literal_separator(true)` removed (only) | 3 red: corpus_evaluators_agree_on_every_row, corpus_matches_literal_verdicts_on_evaluate, tests::<pfx>_single_wildcard_rejects_multi_segment | restored |
| 10 | both of the above removed | 3 red: corpus_matches_literal_verdicts_on_evaluate, ..._on_is_allowed, tests::<pfx>_single_wildcard_rejects_multi_segment (both evaluators wrong the same way, so the agreement test correctly stays green; the literal verdict rows catch it) | restored |

Observation: rows 5 and 6 are individually covered by the same fragment test plus the corpus; either check alone going away is caught.

## Forward-path gate, loopback-only http gates, redaction, WR-03, oauth2 (reverse.rs, route.rs, credential.rs, redact.rs, config.rs, oauth2.rs)

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 11 | `resolve_upstream_target`: `forward_path_matches_policy` check made to pass (shared by all three sites) | 4 red: reverse::spiffe_gate_tests::spiffe_assertion_forward_gate_denies_diverging_wire_path, reverse::spiffe_gate_tests::spiffe_route_forward_gate_denies_diverging_wire_path, reverse::tests::wr01_e2e_gate_alone_blocks_on_unconstrained_route, reverse::tests::wr01_resolve_upstream_target_behavior_literal_rows | restored |
| 11b | site 1 only: `handle_reverse_proxy` calls `parse_upstream_url` directly instead of `resolve_upstream_target` | 2 red: reverse::tests::wr01_e2e_gate_alone_blocks_on_unconstrained_route (behavior), reverse::tests::wr01_structural_all_upstream_parses_are_gated | restored |
| 12a | site 2 helper `spiffe_route_forward_gate`: gate replaced by bare parse | 2 red: reverse::spiffe_gate_tests::spiffe_route_forward_gate_denies_diverging_wire_path (behavior), wr01_structural_all_upstream_parses_are_gated | restored |
| 12b | site 2 call deletion: helper call removed from `handle_spiffe_route` (replaced by a bare parse) | 2 red, both structural: reverse::spiffe_gate_tests::spiffe_handlers_call_their_gate_before_check_host_and_mint, reverse::tests::wr01_structural_all_upstream_parses_are_gated. RESIDUAL, accepted by operator 2026-10-15 (no SpiffeJwtSource test seam); covered structurally only | restored |
| 13a | site 3 helper `spiffe_assertion_forward_gate`: gate replaced by bare parse | 2 red: reverse::spiffe_gate_tests::spiffe_assertion_forward_gate_denies_diverging_wire_path (behavior), wr01_structural_all_upstream_parses_are_gated | restored |
| 13b | site 3 call deletion: helper call removed from `handle_spiffe_assertion_credential` | 2 red, both structural: spiffe_handlers_call_their_gate_before_check_host_and_mint, wr01_structural_all_upstream_parses_are_gated. RESIDUAL, accepted by operator 2026-10-15 (no SpiffeJwtSource test seam); covered structurally only | restored |
| 14 | `is_local_only_target` always returns true | 11 red: s2p_tests::s2p_connect_http_mixed_resolution_dials_nothing, s2p_connect_http_refuses_hostname_without_resolution, s2p_connect_http_refuses_non_loopback_resolved_set, s2p_e2e_http_non_loopback_literal_refused_before_connect, s2p_http_rejects_link_local, s2p_http_rejects_non_local_hostname, s2p_http_rejects_poisoned_mixed_resolution, s2p_http_rejects_unspecified, s2p_http_rejects_v4_mapped_loopback, s2p_is_local_only_target_literal_rows, s2p_scheme_gate_before_mint | restored |
| 15 | `connect_upstream`: `validate_http_upstream_target` call removed | 4 red: s2p_tests::s2p_connect_http_mixed_resolution_dials_nothing, s2p_connect_http_refuses_hostname_without_resolution, s2p_connect_http_refuses_non_loopback_resolved_set, s2p_e2e_http_non_loopback_literal_refused_before_connect | restored |
| 16 | `RouteStore::load` (route.rs): `reject_non_loopback_http_literal` call removed (file is CRLF; edit applied with CRLF) | 1 red: route::tests::s2p_route_load_rejects_http_non_loopback_literal_ip | restored |
| 17a | `handle_spiffe_route`: `http_scheme_gate` neutralised by passing `UpstreamScheme::Https` (equivalent to deleting the gate) | NOTHING red (415 passed). RESIDUAL, accepted by operator 2026-10-15 (no SpiffeJwtSource test seam); covered structurally only. Note: honestly, not even the structural order test pins this call, so the gate is currently pinned only by the helper-level `s2p_*` tests on `http_scheme_gate` itself. Not treated as a D-09 blocker per operator decision | restored |
| 17b | `handle_spiffe_assertion_credential`: same neutralisation | NOTHING red (415 passed). RESIDUAL, accepted by operator 2026-10-15 (same note as 17a) | restored |
| 18a | `spiffe_audit_path` emits the raw path | 1 red: reverse::wr02_tests::wr02_spiffe_audit_path_masks_secrets | restored |
| 18b | `RedactedTarget` phantom masking disabled (`segment_has_phantom` always false, redact.rs) | 9 red: spiffe_gate_tests::spiffe_assertion_forward_gate_denies_diverging_wire_path, spiffe_route_forward_gate_denies_diverging_wire_path, wr02_tests::wr02_audit_reason_lacks_phantom, wr02_encoded_phantom_denial_leaks_nothing, wr02_log_capture_url_path, wr02_pattern_mismatch_error_lacks_phantom, wr02_redacted_target_edge_cases, wr02_redacted_target_masks_secrets, wr02_spiffe_audit_path_masks_secrets | restored |
| 19a | `LoadedCredential` Debug prints the raw credential (credential.rs) | 1 red: credential::tests::test_loaded_credential_debug_redacts_secrets | restored |
| 19b | `strip_userinfo` returns its input unchanged (redact.rs) | 9 red: redact::wr0ab_tests::wr0ab_debug_loaded_route, wr0ab_debug_oauth2_config, wr0ab_debug_oauth2_exchange_config, wr0ab_debug_route_config, wr0ab_debug_route_config_malformed_upstream, wr0ab_debug_spiffe_route_and_cache, wr0ab_strip_userinfo_table, reverse::wr02_tests::wr02_redacted_target_masks_secrets, server::tests::wr02_route_upstream_userinfo_not_logged | restored |
| 20 | WR-03: `validate_url_path_templates` replacement check removed (config.rs; replacement field no longer inspected) | 1 red: config::tests::wr03_url_path_rejects_path_shaping_replacement | restored |
| 21 | WR-03: `CredentialStore::load` substituted-path probe disabled | 2 red: credential::tests::wr03_load_error_never_contains_credential, credential::tests::wr03_path_shaping_credentials_fail_closed | restored |
| 22a | oauth2 `exchange_token`: non-2xx error text includes the response body | 1 red: oauth2::tests::wr02_oauth2_error_body_not_logged | restored |
| 22b | oauth2 `exchange_assertion_for_token`: non-2xx error text includes the response body | 1 red: oauth2::tests::wr02_jwt_assertion_error_status_body_not_echoed | restored |
| 23 | WR-05: `connect_upstream` http gate moved after the dial | 2 red: s2p_tests::s2p_connect_http_mixed_resolution_dials_nothing, s2p_connect_http_refuses_hostname_without_resolution | restored |

## Suite gaps

None closed by new tests. The only rows without a behavior-level red are the operator-accepted residuals: 12b, 13b (structural-only red) and 17a, 17b (no red at all). No code or test was added in this plan.

## End state

- `git status --porcelain crates/`: empty (0 lines).
- `cargo test -p nono-sandbox-proxy --lib`: `running 415 tests`, `test result: ok. 415 passed; 0 failed`.
- `cargo test -p nono-sandbox-proxy --lib -- config::endpoint_regression`: `running 15 tests`, `ok. 15 passed`.
- No revert commits in `git log`.

---

# Pack-trust perturbation evidence (plan 121-10)

Scope: `crates/nono-cli` (package `nono-sandbox-cli`), pack-trust controls for UPSEC-01 and D-20 (`profile_runtime.rs`, `policy.rs`).

## Protocol

- Preflight: `git status --porcelain crates/` printed nothing before every row.
- Selector (every row): `cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_ policy::tests::load_package_groups_`. Every run printed `running 17 tests` (19 after the two tests added below), so no 0-test false green.
- One scratch edit in one file per row, located by symbol. The files are LF; `git diff --stat` was captured after each edit and showed the edit applied. Red names captured, then `git checkout -- <that file>`, then `git status --porcelain crates/` re-checked: 0 lines after every row ("restored"). No perturbation was committed.
- Test names are written without the `profile_runtime::tests::` / `policy::tests::` prefix.

## Suite gaps found and closed (blocker rule)

Rows P5 and P8 first turned NOTHING red (17 passed). Both were genuine test gaps, closed by two small tests in the existing `profile_runtime` test module, committed alone (`5d46f43e`) before the rows were redone:

- P5: `verify_stored_bundles_requires_package_json_entry` locks `package.json`, so the lockfile-coverage check fired first and masked the explicit manifest check. New test `verify_stored_bundles_requires_package_json_entry_when_unlocked` leaves the manifest out of the lockfile.
- P8: the in-pass installed-file vs lockfile digest comparison is unreachable through the public entry (the artifact hash pass runs first). New test `verify_stored_bundles_rejects_file_that_differs_from_lockfile_digest` calls the function directly.

## Rows

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| P1 | `verify_stored_bundles`: missing-path error replaced by `continue` | 1 red: verify_stored_bundles_rejects_entry_with_unresolvable_installed_path | restored |
| P2 | duplicate-name rejection disabled | 7 red: verify_stored_bundles_rejects_duplicate_bundle_entries, ..._entry_digest_that_differs_from_file_bytes, ..._entry_with_unresolvable_installed_path, ..._installed_path_that_differs_from_artifact, ..._locked_artifact_without_bundle_entry, ..._unsafe_installed_path_before_existence_check, verify_stored_bundles_requires_package_json_entry | restored |
| P3 | not-in-lockfile rejection disabled | 2 red: verify_stored_bundles_rejects_bad_entry_listed_last, verify_stored_bundles_rejects_entry_not_in_lockfile | restored |
| P4 | lock-key-without-bundle-entry rejection disabled | 2 red: verify_stored_bundles_rejects_empty_bundle_for_locked_artifacts, verify_stored_bundles_rejects_locked_artifact_without_bundle_entry | restored |
| P5 | required `package.json` entry check disabled (redone after the new test) | 1 red: verify_stored_bundles_requires_package_json_entry_when_unlocked (first attempt: nothing red, see gaps) | restored |
| P6 | installed_path vs artifact component-equality check disabled | 1 red: verify_stored_bundles_rejects_installed_path_that_differs_from_artifact | restored |
| P7 | entry digest vs installed-file bytes check disabled | 1 red: verify_stored_bundles_rejects_entry_digest_that_differs_from_file_bytes | restored |
| P8 | installed-file vs lockfile sha256 check disabled (redone after the new test) | 1 red: verify_stored_bundles_rejects_file_that_differs_from_lockfile_digest (first attempt: nothing red, see gaps) | restored |
| P9 | `load_package_groups`: `verify_pack_trust` call skipped | 1 red: load_package_groups_rejects_groups_json_without_trust_bundle | restored |
| P10 | `load_package_groups`: groups.json-must-be-a-lockfile-key check removed (absent key treated as unconstrained) | 1 red: load_package_groups_rejects_groups_json_not_in_lockfile | restored |
| P11 | `load_package_groups`: re-hash of the parsed bytes disabled | NOTHING red (17 passed). RESIDUAL, accepted: the re-hash is shadowed by `verify_pack_trust`'s own artifact hash check, which runs just before it; only a file swap between the two reads could reach it, and no deterministic test can race that. The re-hash is defense in depth | restored |
| P12 | `load_package_groups`: lockfile read error returns `Ok(())` | 1 red: load_package_groups_rejects_corrupt_lockfile | restored |
| P13 | ordering guard: existence check moved ahead of `validate_bundle_relative_path` | 2 red: verify_stored_bundles_rejects_entry_with_unresolvable_installed_path, verify_stored_bundles_rejects_unsafe_installed_path_before_existence_check | restored |
| P14 | order independence: bundle parse folded into the first per-entry pass (an earlier entry fails in parse before a later bad entry is checked) | 9 red, including the targeted verify_stored_bundles_rejects_bad_entry_listed_last | restored |

Note on the first P14 attempt: placing the parse in the second pre-pass turned four other tests red but not the targeted one, because the name-set pass runs before it. The row above is the correct placement (first pass), which turns the targeted test red.

## D-19: advisory status (read-only)

- A read-only `gh api` GET on the advisory recorded in the local-only `.private/upstream-disclosure-fragment/` directory returned HTTP 200 on the repository security-advisory endpoint; state word: `triage`. The public advisories endpoint returned HTTP 404 (not published). Checked 2026-10-15. A private report has been filed upstream; no response yet.
- The push hold persists until the upstream response arrives. This phase never pushed (`git reflog` contains no push entry) and did not edit any existing hold line (D-18). No advisory id, response body or repro detail is recorded here (D-17).

## Manual UAT

Manual UAT item (carry-forward, same as plans 01 and 07): Positive path not automated: no signed-pack fixture exists. Manual UAT: run `nono pull <signed ref> --force`, then run a profile that uses the pack; expect a clean load. Also, if the pack ships groups.json, expect its groups to appear after the same load.

## Residuals and operator-review items

Accepted residuals:
1. Four handler-level SPIFFE tests (plan 04) are not written: no `SpiffeJwtSource` test seam. Operator decision 2026-10-15. Covered structurally only (rows 12b, 13b above).
2. ~~SPIFFE-handler scheme-gate call is pinned by no test~~ **CLOSED structurally 2026-10-15 (operator-requested, commit `709c85e6`).** Rows 17a/17b originally turned nothing red. New source-level pin `reverse::spiffe_gate_tests::spiffe_handlers_scheme_gate_parsed_scheme_before_mint` requires each handler to bind `upstream_scheme` from its forward-gate helper, pass it unshadowed with `&check.resolved_addrs` to exactly one `http_scheme_gate` call between `check_host` and the mint, and answer 502 + return on refusal before the mint. Re-run perturbations (scratch edit, restored from backup, file byte-identical after each): 17a route passes `UpstreamScheme::Https` → red ("not fed the parsed scheme"); 17b assertion handler same → red; route refusal `return` removed → red ("refusal does not return"); `let upstream_scheme = UpstreamScheme::Https;` shadow inserted before the route gate → red ("rebound or shadowed"). Still structural, not behavioral: residual 1 (no `SpiffeJwtSource` seam) continues to apply. Gates after: proxy lib 416 passed, `payload_surface_scan` 4 passed, workspace clippy `--all-targets` exit 0, fmt exit 0.
3. P11: the post-verification re-hash in `load_package_groups` is shadowed by `verify_pack_trust`; accepted as defense in depth.
4. Positive path (a validly signed pack, including its groups.json, still verifies and merges, with real Sigstore crypto) has no fixture: manual UAT above.
5. Known flaky test: `wr02_audit_reason_lacks_phantom` (about 2 in 35 runs capture nothing under CPU load).

Operator-review items:
- Plan 06 executor interpretations of D-22: `/` is allowed inside a credential value; a `?` rejection was added; the `/bot{}/getMe` glued-`..` case loads; a `url_path` route without `path_pattern` is not rejected at load.
- Plan 08: the disposition for #983 (cdeeb5b9) is PROPOSED SKIP, awaiting operator confirmation.

## Phase-wide gates

| Gate | Command | Result |
|---|---|---|
| fmt | `cargo fmt --all -- --check` | exit 0 (re-run on the final tree: exit 0) |
| workspace clippy | `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` | exit 0 (re-run on the final tree after the last commit: exit 0) |
| linux-gnu cross clippy | `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` (Docker Server Version 29.7.2) | exit 0 |
| apple-darwin clippy | `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset) | exit 0 |
| pack-trust selector | `cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_ policy::tests::load_package_groups_` | `running 19 tests`, `ok. 19 passed` |
| proxy lib | `cargo test -p nono-sandbox-proxy --lib` | `running 415 tests`, `ok. 415 passed` |
| full workspace | `cargo test --workspace --no-fail-fast` | exit 101 (see below) |

The two cross-target runs preceded the final two commits, which touch test-only code (`#[cfg(test)]`); clippy without `--all-targets` does not compile test code, and the final-tree host `--all-targets` clippy covers it.

### Full workspace test run vs the documented Windows baseline

3567 passed, 13 failed, plus 2 test binaries hung and were killed by hand (the known stalling CLI sweep).

- Baseline members (documented, environment-specific): `nono` bin failures `config::tests::nono_home_dir_falls_through_when_unset`, `nono_home_dir_rejects_non_absolute_override`, `nono_home_dir_returns_override_when_set`, `test_validated_home_falls_back_to_userprofile`, `test_validated_home_ignores_non_absolute_home_when_userprofile_exists`, `user_state_dir_uses_localappdata_on_windows`, `audit_session::tests::discover_sessions_does_not_warn_when_legacy_audit_root_is_empty`, `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name` (8 of the 9; the three `protected_paths` baseline names did not fail this run).
- Environmental, not in the written baseline, none in files this phase touches: `exec_strategy::labels_guard::tests::non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap` (test setup runs `icacls /setowner` and needs elevation); `audit_attestation` x2 (`audit_verify_reports_signed_attestation_with_pinned_public_key`, `rollback_signed_session_verifies_from_audit_dir_bundle`; the test runs the Unix path `/bin/pwd`, which does not exist on Windows); `env_vars::windows_run_ignores_unverified_localappdata_override_when_runtime_root_is_verified` (live Windows run under a bash shell; the `env_vars` binary also hung and was killed); `prune_alias_deprecation` (hung on `prune_alias_emits_stderr_deprecation_note_on_invocation` and was killed). A base-commit comparison was not run for these.
- REGRESSION found and fixed: `payload_surface_scan` (2 failures in `nono-sandbox-proxy`). Two tests added by plan 04 searched a string literal containing a closing brace; the scan counts braces textually, ended at depth -2 and panicked. The file was balanced (depth 0) at the phase base. Fixed by writing the brace as an escape (`\x7d`; same string value, test behavior unchanged), commit `44475b7f`; the 4 scan tests now pass and `--lib` still shows 415 passed. This was also a miss of plan 09, whose runs used `--lib` only.

## Decision map

| Requirement / decision | Plan | Evidence |
|---|---|---|
| UPSEC-01 (pack-trust fail-closed) | 01, 07, 10 | Pack-trust rows P1-P14 above |
| UPSEC-02 (endpoint-policy regression suite) | 02, 03, 04, 05, 06, 09 | Rows 1-23 of the proxy section |
| UPSEC-03 (12-commit table) | 08 | `121-UPST13-DISPOSITION.md`; #983 proposed skip pending operator |
| D-01 skip-class, D-02 not-in-lockfile reject, D-03 error shape, D-04 test name | 01 | P1-P8, P13, P14 |
| D-05 shared corpus, D-06 location, D-07 delete oracle, D-08 coverage of shipped fixes | 02, 03 | Rows 1-10 (corpus_* reds) |
| D-09 perturbation per fix and control | 09, 10 | all rows; P11 and rows 17a/17b are recorded residuals |
| D-10 sequential, clean-tree preflight, restore proof | 09, 10 | Protocol sections |
| D-11 WR-03, D-22 substituted-path rule | 06 | Rows 20, 21; D-22 interpretations listed above |
| D-12 direct evidence instead of timing | 03 | Rows 15, 23 |
| D-13 I-3 fail instead of skip | 03 | test-hygiene decision; no production control to perturb, no row |
| D-14 WR-C | 03 | Rows 18a, 18b |
| D-15 WR-D | 04, 05 | Rows 18a-19b, 22a, 22b |
| D-16 dispositions | 08 | disposition table |
| D-17 fork-behavior-only wording, D-18 no hold-line edits | all | this file; grep gates in the plan |
| D-19 advisory status | 10 | D-19 section above |
| D-20 groups.json trust | 07, 10 | P9-P12 (P11 residual) |
| D-21 forward-path gate seam for sites 2 and 3 | 04, 09 | Rows 11-13b; handler-level tests an accepted residual |
| D-23 package.json required entry | 01, 10 | P5 (with the added test) |
