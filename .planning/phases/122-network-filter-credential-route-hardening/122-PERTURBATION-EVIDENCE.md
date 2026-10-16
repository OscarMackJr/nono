# Phase 122 Perturbation Evidence

Plan 122-02 creates this file (NETH-04). Later plans append their sections.

## Protocol

- Preflight: `git status --porcelain crates/` printed nothing before every row.
- One scratch edit in one file per row, located by symbol. Tests run, red names captured with the `running N tests` count, then `git checkout -- <that file>`, then `git status --porcelain crates/` re-checked.
- Every row ends "restored": the post-restore status was empty. No perturbation was committed.
- Test names containing an advisory-id prefix are written here as `<pfx>_...` (public-repo rule).

## NETH-04 (capability.rs, nono-wfp-service.rs)

### Pre-change RED proof

Run on the pre-change logic (checks absent, `validate_wfp_port_range` a stub returning Ok):

- `cargo test -p nono-sandbox --lib capability::tests::test_localhost_port_range` (6 tests): RED = test_localhost_port_range_rejects_zero_end, test_localhost_port_range_rejects_inverted. Green (allowed characterization): accepts_single_port, builder, mutable, rejects_zero_start.
- `cargo test -p nono-sandbox-cli --bin nono-wfp-service port_range` (6 tests): RED = port_range_validator_rejects_ill_formed_ranges, port_range_zero_end_or_zero_start_is_refused, port_range_inverted_is_refused_install_fails. Green (characterization): port_range_single_port_and_normal_range_are_accepted plus the 2 pre-existing range tests.
- The pure `validate_wfp_port_range` could not be made non-cfg: the whole `windows_impl` module is Windows-only, so Linux/macOS cannot cover the emitter tests.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `CapabilitySet::allow_localhost_port_range`: `end == 0` check deleted (only) | 1 red of 6 run: capability::tests::test_localhost_port_range_rejects_zero_end | restored |
| 2 | `allow_localhost_port_range`: `end < start` check deleted (only) | 1 red of 6 run: capability::tests::test_localhost_port_range_rejects_inverted | restored |
| 3 | `add_localhost_port_range`: `end == 0` check deleted (only) | 1 red of 6 run: capability::tests::test_localhost_port_range_rejects_zero_end (mutable half) | restored |
| 3b | `add_localhost_port_range`: `end < start` check deleted (only) | 1 red of 6 run: capability::tests::test_localhost_port_range_rejects_inverted (mutable half) | restored |
| 4a | `build_policy_filter_specs`: both `validate_wfp_port_range` calls removed from the range loops (6-test run) | 2 red: windows_impl::tests::port_range_inverted_is_refused_install_fails, windows_impl::tests::port_range_zero_end_or_zero_start_is_refused | restored |
| 4b | `add_policy_filter` FWP_RANGE0 arm: `validate_wfp_port_range` call removed. First run (6 tests): 0 red = suite gap. After gap test (8 tests): | 1 red: windows_impl::tests::port_range_emitter_arm_calls_validator_before_building_range | restored |
| 5 | `install_wfp_policy_filters`: `?` on `build_policy_filter_specs` replaced by `.unwrap_or_default()`. First run (6 tests): 0 red = suite gap. After gap test (8 tests): | 1 red: windows_impl::tests::port_range_install_propagates_refusal_with_question_mark | restored |

Selectors: rows 1-3b `cargo test -p nono-sandbox --lib capability::tests::test_localhost_port_range` (running 6 tests); rows 4a-5 `cargo test -p nono-sandbox-cli --bin nono-wfp-service port_range` (6 tests for 4a and the first 4b/5 runs, 8 tests after the gap tests).

## Suite gaps found and closed (blocker rule)

- Rows 4b and 5 initially turned nothing red: the FWP_RANGE0 arm and the `?` propagation in `install_wfp_policy_filters` are only reachable with a live WFP engine. Closed in commit 79bcb1f6 (committed alone before the rows were redone) with two structural source-scan tests, `port_range_emitter_arm_calls_validator_before_building_range` and `port_range_install_propagates_refusal_with_question_mark`. Residual: these are structural, not behavioural (no WFP engine seam in unit tests).

## End state

`git status --porcelain crates/` printed nothing after the last row (empty).

## NETH-01/02 core (net_filter.rs)

### Pre-change RED proof

Run on stubs (`normalize_host` lowercase-only, `check_name` pre-change logic, `check_resolved` link-local only): `cargo test -p nono-sandbox --lib net_filter` = 41 tests run, 33 passed (original 30 + 3 characterization), 8 RED on assertion: normalize_host_accept_corpus, normalize_host_reject_corpus, check_name_denies_every_metadata_variant_in_both_modes, check_name_denies_every_explicit_deny_variant_in_both_modes, check_name_strict_and_allowlist_verdicts, check_name_unnormalizable_is_denied_with_class_only, check_resolved_denies_link_local_and_metadata_ips, check_host_composes_name_then_resolved_on_canonical_host.

### Perturbation rows (post-implementation, impl commit 2943e2cf + gap commit f7268e38)

Selector for every row: `cargo test -p nono-sandbox --lib net_filter` (42 tests after the gap commit; row 1's first run was 41 tests, see Suite gaps). Each row applied by a single scripted regex replace, then `git checkout -- crates/nono/src/net_filter.rs`; `git status --porcelain crates/` empty after every row.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `normalize_host`: control/whitespace rejection replaced by `if false` | 1 red of 42: normalize_host_reject_classes_are_literal (after gap closure; 0 red of 41 before) | restored |
| 2 | `normalize_host`: trailing-dot strip removed | 5 red of 41: check_name_denies_every_metadata_variant_in_both_modes, check_name_strict_and_allowlist_verdicts, check_name_denies_every_explicit_deny_variant_in_both_modes, check_host_composes_name_then_resolved_on_canonical_host, normalize_host_accept_corpus | restored |
| 3 | `normalize_host`: `trim_end_matches('.')` (strip ALL trailing dots) | 2 red of 41: check_name_unnormalizable_is_denied_with_class_only, normalize_host_reject_corpus (`example.com..` accepted) | restored |
| 4 | `normalize_host`: empty-label check reduced to `is_empty()` | 2 red of 41: check_name_unnormalizable_is_denied_with_class_only, normalize_host_reject_corpus | restored |
| 5 | `normalize_host`: IDNA step replaced by `to_lowercase()` | 5 red of 42: check_name_denies_every_metadata_variant_in_both_modes, normalize_host_accept_corpus, check_name_denies_every_explicit_deny_variant_in_both_modes, normalize_host_reject_corpus, normalize_host_reject_classes_are_literal (first attempt did not compile: type annotation in the scratch edit; redone) | restored |
| 6 | `normalize_host`: numeric-IPv4 arm returns Domain instead of Ip | 3 red of 41: check_host_composes_name_then_resolved_on_canonical_host, check_name_denies_every_metadata_variant_in_both_modes, normalize_host_accept_corpus | restored |
| 7 | `normalize_host`: IPv6-bracket branch disabled | 2 red of 41: check_name_denies_every_metadata_variant_in_both_modes, normalize_host_accept_corpus | restored |
| 8 | `normalize_host`: length cap `if false` | 1 red of 41: normalize_host_reject_corpus | restored |
| 9 | `check_name`: metadata compare on RAW lowercased host | 2 red of 41: check_name_denies_every_metadata_variant_in_both_modes, check_host_composes_name_then_resolved_on_canonical_host | restored |
| 10 | `CLOUD_METADATA_HOSTS`: `fd00:ec2::254` entry removed | 3 red of 41: check_name_denies_every_metadata_variant_in_both_modes, check_resolved_denies_link_local_and_metadata_ips, metadata_hosts_const_contains_union | restored |
| 11 | `check_name`: early `return None` in allow-all mode before deny/metadata | 6 red of 41: check_host_composes_name_then_resolved_on_canonical_host, check_name_denies_every_explicit_deny_variant_in_both_modes, check_name_denies_every_metadata_variant_in_both_modes, test_user_deny_case_insensitive, test_user_deny_host_exact, test_user_deny_host_wildcard | restored |
| 12 | `check_name`: strict-empty branch disabled (`if false`) | 2 red of 41: check_name_strict_and_allowlist_verdicts, test_strict_filter_empty_allowlist_denies | restored |
| 13 | `check_name`: un-normalizable branch returns `None` | 1 red of 41: check_name_unnormalizable_is_denied_with_class_only | restored |

## Suite gaps (NETH-01/02 core)

- Row 1 initially turned nothing red (0 of 41). Reason: `idna` with `AsciiDenyList::URL` already rejects NUL, space, tab, DEL, C1, nbsp, U+3000 and U+2028 (all seven extra inputs added to the corpus were also rejected without the explicit pre-check), so the explicit control/whitespace check is defense in depth and only its class label (`control-character` vs `invalid-idna`) is observable. Closed in commit f7268e38 (committed alone) by `normalize_host_reject_classes_are_literal`, which pins the class label per input. Row 1 then redone: red.
- Honest residual: the explicit pre-check has no behavioural effect on accept/reject today; it is retained as defense in depth against an `idna` change and for a stable audit class.

## End state (NETH-01/02 core)

`git status --porcelain crates/` printed nothing after the last row (empty).

## NETH-01/02 proxy (filter.rs, config.rs, external.rs)

### Pre-change RED proof

Run on stubs (`check_host_with_resolver` = pre-change DNS-first logic through the closure; `check_name_only` = `check_host_with_ips(host, &[])`; no_proxy validators unchanged; `connect_upstream_tls` fallback intact).

- `cargo test -p nono-sandbox-proxy --lib filter::`: 19 run, 13 passed, 6 RED on assertion: allowed_name_resolves_the_canonical_form_exactly_once, denied_and_unnormalizable_names_never_reach_the_resolver, denied_punycode_variant_never_reaches_the_resolver, disallowed_name_in_allowlist_mode_never_reaches_the_resolver, empty_resolution_on_an_allowed_name_is_denied_with_reason, resolution_error_on_an_allowed_name_is_denied_with_reason.
- `cargo test -p nono-sandbox-proxy --lib host_regression`: 6 run, 3 RED: no_proxy_accepts_a_trailing_dot_suffix_entry_as_normalized, no_proxy_validators_agree_with_the_filters_on_unconfigured_rows, three_consumers_agree_on_the_classification_rule.
- `reverse::s2p_tests::connect_upstream_tls_with_no_resolved_addrs_never_dials`: RED (pre-change fallback dials the host).
- `external::tests::external_path_uses_name_only_gate_not_resolving_check`: RED.
- `cargo test -p nono-sandbox-proxy --test spiffe_integration`: 6 passed (guard untouched).
