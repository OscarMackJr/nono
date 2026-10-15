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
