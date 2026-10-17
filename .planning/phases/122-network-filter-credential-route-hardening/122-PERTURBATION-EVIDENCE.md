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

### Perturbation rows (post-implementation, impl commit e0973e33)

Selector for every row: `cargo test -p nono-sandbox-proxy --lib` (437 tests on the restored tree). Each row applied by a scripted exact-string replace, then `git checkout -- <file>`; `git status --porcelain crates/` empty after every row.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `check_host_with_resolver`: resolver called BEFORE `name_gate` (DNS-first) | 5 red of 437: allowed_name_resolves_the_canonical_form_exactly_once, bracketed_ipv6_connect_target_is_classified_correctly, denied_and_unnormalizable_names_never_reach_the_resolver, denied_punycode_variant_never_reaches_the_resolver, disallowed_name_in_allowlist_mode_never_reaches_the_resolver | restored |
| 2 | `name_gate`: `check_name` call removed | 7 named red (proxy_filter_matches_literal_verdicts, three_consumers_agree_on_the_classification_rule, denied_and_unnormalizable_names_never_reach_the_resolver, denied_punycode_variant_never_reaches_the_resolver, disallowed_name_in_allowlist_mode_never_reaches_the_resolver, name_only_allows_an_allowed_unresolvable_name, name_only_denies_denied_and_metadata_variants_without_a_resolver) PLUS a server/connect test hung (denied host now reached real upstream); run killed at timeout, counts as red | restored |
| 3 | resolver receives RAW `host` instead of canonical | 1 red: allowed_name_resolves_the_canonical_form_exactly_once | restored |
| 4 | D-09: resolver `Err` mapped to allow | 1 red: resolution_error_on_an_allowed_name_is_denied_with_reason | restored |
| 5 | D-09: `resolved.is_empty()` deny disabled | 2 red: empty_resolution_on_an_allowed_name_is_denied_with_reason, resolution_error_on_an_allowed_name_is_denied_with_reason | restored |
| 6 | `resolved_addrs` returned on deny (rebinding guard) | 2 red: resolved_link_local_is_denied_and_loopback_is_allowed, resolved_metadata_ip_is_denied | restored |
| 7 | `check_resolved` skipped (always Allow) | 2 red: resolved_link_local_is_denied_and_loopback_is_allowed, resolved_metadata_ip_is_denied | restored |
| 8 | external.rs reverted to `check_host` | 1 red: external::tests::external_path_uses_name_only_gate_not_resolving_check | restored |
| 9 | `check_name_only` performs a lookup | 1 red: name_only_allows_an_allowed_unresolvable_name | restored |
| 10 | `normalize_no_proxy_label` (shared by both validators) reverted to lowercase-only | 2 red: no_proxy_validators_agree_with_the_filters_on_unconfigured_rows, three_consumers_agree_on_the_classification_rule | restored |
| 11 | `validate_no_proxy_host_pattern`: canonical-pattern metadata overlap check removed (raw pattern only) | 2 red: no_proxy_validators_agree_with_the_filters_on_unconfigured_rows, three_consumers_agree_on_the_classification_rule | restored |
| 12 | no_proxy metadata list reverted to a private copy lacking `fd00:ec2::254` | 3 red: no_proxy_validators_agree_with_the_filters_on_unconfigured_rows, three_consumers_agree_on_the_classification_rule, test_validate_no_proxy_entry_rejects_non_host_values | restored |
| 13 | un-normalizable class returns allow (`name_gate`) | 4 red: proxy_filter_matches_literal_verdicts, three_consumers_agree_on_the_classification_rule, denied_and_unnormalizable_names_never_reach_the_resolver, name_only_denies_denied_and_metadata_variants_without_a_resolver | restored |
| 14 | `connect_upstream_tls`: raw `TcpStream::connect(host:port)` fallback restored | 1 red: reverse::s2p_tests::connect_upstream_tls_with_no_resolved_addrs_never_dials | restored |

Note on rows 10/11: `validate_no_proxy_entry` has no normalizer call of its own (it delegates to `validate_no_proxy_host_pattern`), so the "separate control per validator" became two controls on the shared helper and on the pattern-level canonical metadata check.

## Suite gaps (NETH-01/02 proxy)

None. Every row turned at least one test red.

## End state (NETH-01/02 proxy)

`git status --porcelain crates/` printed nothing after the last row (empty).

## NETH-03 (net_filter.rs, filter.rs, server.rs, proxy_runtime.rs)

### Pre-change RED proof

Stubs only (try_* wrap the infallible constructors, `check_name(host, port)` ignores the port, `parse_*_entry` are legacy). Failing on assertion:

- `cargo test -p nono-sandbox --lib net_filter`: 43 passed, 8 failed: neth03_allow_host_port_is_fatal_with_fix_text, neth03_bracketed_ipv6_port_deny, neth03_deny_entry_rejections_are_fatal_and_name_the_entry, neth03_malformed_allow_entries_are_fatal, neth03_parse_allow_and_deny_agree_on_host_normalization, neth03_port_deny_beats_wildcard_allow_and_allow_all, neth03_port_scoped_exact_deny_blocks_that_port_only, neth03_port_scoped_wildcard_deny_blocks_subdomains_on_that_port_only. (neth03_bare_deny_blocks_every_port passes pre-change by design: it pins that bare deny keeps blocking all ports.)
- `cargo test -p nono-sandbox-proxy --lib filter::`: 19 passed, 2 failed: neth03_proxy_try_new_rejects_host_port_allow_and_malformed, neth03_proxy_try_with_denied_hosts_rejects_malformed_and_applies_port. `server::tests::start_rejects_host_port_allow_and_malformed_deny_entries` fails (1 failed).
- `cargo test -p nono-sandbox-cli --bin nono proxy_runtime::`: 31 passed, 1 failed: endpoint_route_upstream_port_is_stripped_from_allowed_hosts.

### Perturbation rows (post-implementation, impl commit d3b4c435)

Selectors (counts on the restored tree): `cargo test -p nono-sandbox --lib net_filter` (50 tests), `cargo test -p nono-sandbox-proxy --lib` (440 tests), `cargo test -p nono-sandbox-cli --bin nono -- proxy_runtime:: query_ext::` (57 tests). Each row: scripted exact-string perl edit, run selector, `git checkout -- <file>`; `git status --porcelain crates/` empty before and after every row.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `check_name`: port-scoped deny block never entered (port ignored) | 4 red: neth03_bracketed_ipv6_port_deny, neth03_port_scoped_exact_deny_blocks_that_port_only, neth03_port_scoped_wildcard_deny_blocks_subdomains_on_that_port_only, neth03_port_deny_beats_wildcard_allow_and_allow_all | restored |
| 2 | `try_with_denied_hosts`: `host:port` pushed to the bare `deny_hosts` (over-block) | 3 red: neth03_bracketed_ipv6_port_deny, neth03_port_scoped_exact_deny_blocks_that_port_only, neth03_port_deny_beats_wildcard_allow_and_allow_all | restored |
| 3 | `check_name`: port-scoped deny evaluated only when the allowlist is empty (wildcard allow wins) | 1 red: neth03_port_deny_beats_wildcard_allow_and_allow_all | restored |
| 4 | `check_name`: bare-host deny only honoured on ports 80/443 | 2 red: neth03_bare_deny_blocks_every_port, neth03_bracketed_ipv6_port_deny | restored |
| 5 | `check_name`: `deny_suffix_ports` never consulted | 1 red: neth03_port_scoped_wildcard_deny_blocks_subdomains_on_that_port_only | restored |
| 6 | `split_host_port`: bracketed `[v6]` branch disabled | 2 red: neth03_bracketed_ipv6_port_deny, neth03_deny_entry_rejections_are_fatal_and_name_the_entry | restored |
| 7 | `parse_port`: range `80-90` parsed as 80 | 1 red: neth03_deny_entry_rejections_are_fatal_and_name_the_entry | restored |
| 8 | `parse_allow_entry`: `host:port` check disabled (port ignored) | 2 red: neth03_allow_host_port_is_fatal_with_fix_text, neth03_parse_allow_and_deny_agree_on_host_normalization | restored |
| 9 | `HostFilter::try_new`: parse error swallowed (`unwrap_or(Any)`) | 2 red: neth03_allow_host_port_is_fatal_with_fix_text, neth03_malformed_allow_entries_are_fatal | restored |
| 10 | `parse_host_pattern`: `*evil.com` accepted via `strip_prefix('*')` | 2 red: neth03_malformed_allow_entries_are_fatal, neth03_deny_entry_rejections_are_fatal_and_name_the_entry | restored |
| 11 | `try_with_denied_hosts`: malformed deny entry skipped (`continue`), the fail-open class | 1 red: neth03_deny_entry_rejections_are_fatal_and_name_the_entry | restored |
| 12 | server.rs `start`: allow-list constructor Err mapped to `allow_all()` | 1 red: server::tests::start_rejects_host_port_allow_and_malformed_deny_entries | restored |
| 13 | proxy_runtime.rs: endpoint upstream port strip removed | 1 red: proxy_runtime::tests::endpoint_route_upstream_port_is_stripped_from_allowed_hosts | restored |
| 14 | query_ext.rs: constructor Err mapped to allow-all | 1 red: query_ext::tests::test_query_network_invalid_allowlist_is_denied_not_allow_all | restored |
| 15 | server.rs `start`: deny-list constructor Err mapped to `allow_all()` (extra row) | 1 red: server::tests::start_rejects_host_port_allow_and_malformed_deny_entries | restored |

## Suite gaps (NETH-03)

None. Every row turned at least one test red. Note: rows 12 and 15 share one test that loops over four configs; each row was proven independently red.

## End state (NETH-03)

`git status --porcelain crates/` printed nothing after the last row (empty). Gates: `cargo fmt --all -- --check` ok; `cargo build --workspace --all-targets` ok; cross clippy x86_64-unknown-linux-gnu exit 0; cargo-zigbuild clippy x86_64-apple-darwin (SDKROOT unset) exit 0. The 36-binary `--bin nono` sweep is deferred to plan 11.

## NETH-03 CLI surfaces

### Pre-change RED proof

Stubbed signatures keep the pre-change semantics (`expand_proxy_allow`/`expand_proxy_deny` return `Ok` of the old port-stripped list; `validate_*` helpers are no-ops), so the new tests fail on assertion. Selector counts at RED: `network_policy::` (new tests listed), `proxy_runtime::` 37 run, `proxy_command::` 12 run, `profile::` 334 run.

- network_policy:: red: expand_proxy_allow_rejects_host_port_with_actionable_error, expand_proxy_deny_preserves_ports, expand_proxy_deny_rejects_malformed, allow_entry_verdict_is_identical_across_surfaces, deny_entry_verdict_is_identical_across_surfaces, validate_allow_domain_entries_rejects_host_port_plain_and_endpoint_less, validate_deny_domain_entries_rejects_control_char. The embedded sweep (embedded_network_policy_entries_all_parse_under_core_grammar) is GREEN pre-change: the shipped data already satisfies the grammar.
- proxy_runtime:: red (5): validate_user_domain_lists_rejects_allow_host_port, validate_user_domain_lists_rejects_malformed_deny, prepare_proxy_launch_options_rejects_allow_domain_host_port_flag, prepare_proxy_launch_options_rejects_malformed_deny_domain_flag, build_proxy_config_preserves_deny_ports_and_rejects_allow_host_port.
- proxy_command:: red (2): allow_domain_host_port_flag_is_fatal, deny_domain_malformed_flag_is_fatal_and_port_deny_is_kept.
- profile:: red (3): neth03_profile_rejects_allow_domain_host_port, neth03_profile_rejects_malformed_no_proxy_and_upstream_bypass, neth03_finalize_rejects_inherited_allow_host_port.

### Perturbation rows (post-implementation, impl commit e222445a)

Selectors (counts on the restored tree): `network_policy::` 55 tests, `proxy_runtime::` 38, `proxy_command::` 12, `profile::` 334 (all `cargo test -p nono-sandbox-cli --bin nono <selector>`). The perturbation driver ran the four selectors in one invocation (`-- network_policy:: proxy_runtime:: proxy_command:: profile::`) per row, then `git checkout -- <file>`; `git status --porcelain crates/` was empty after every row and nothing else edited crates/ meanwhile.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | expand_proxy_allow validates the port-stripped host (host:port accepted) | 9 red: allow_entry_verdict_is_identical_across_surfaces, expand_proxy_allow_rejects_host_port_with_actionable_error, validate_allow_domain_entries_rejects_host_port_plain_and_endpoint_less, profile::neth03_finalize_rejects_inherited_allow_host_port, profile::neth03_profile_rejects_allow_domain_host_port, proxy_command::allow_domain_host_port_flag_is_fatal, proxy_runtime::build_proxy_config_preserves_deny_ports_and_rejects_allow_host_port, proxy_runtime::prepare_proxy_launch_options_rejects_allow_domain_host_port_flag, proxy_runtime::validate_user_domain_lists_rejects_allow_host_port | restored |
| 2 | expand_proxy_deny strips the port again | 2 red: expand_proxy_deny_preserves_ports, proxy_runtime::build_proxy_config_preserves_deny_ports_and_rejects_allow_host_port | restored |
| 3 | expand_proxy_deny drops the [v6]:port entries | 2 red: expand_proxy_deny_preserves_ports, proxy_runtime::build_proxy_config_preserves_deny_ports_and_rejects_allow_host_port | restored |
| 4 | validate_user_domain_lists: allow validation removed | 3 red: proxy_command::allow_domain_host_port_flag_is_fatal, proxy_runtime::prepare_proxy_launch_options_rejects_allow_domain_host_port_flag, proxy_runtime::validate_user_domain_lists_rejects_allow_host_port | restored |
| 5 | validate_user_domain_lists: deny validation removed | 3 red: proxy_command::deny_domain_malformed_flag_is_fatal_and_port_deny_is_kept, proxy_runtime::prepare_proxy_launch_options_rejects_malformed_deny_domain_flag, proxy_runtime::validate_user_domain_lists_rejects_malformed_deny | restored |
| 6 | nono proxy: user domain list validation call removed | 2 red: proxy_command::allow_domain_host_port_flag_is_fatal, proxy_command::deny_domain_malformed_flag_is_fatal_and_port_deny_is_kept | restored |
| 7 | profile load: allow_domain validation removed | 3 red: allow_entry_verdict_is_identical_across_surfaces, profile::neth03_finalize_rejects_inherited_allow_host_port, profile::neth03_profile_rejects_allow_domain_host_port | restored |
| 8 | profile load: deny_domain validation removed | 1 red: deny_entry_verdict_is_identical_across_surfaces | restored |
| 9 | profile load: no_proxy validation reverted to none | 1 red: profile::neth03_profile_rejects_malformed_no_proxy_and_upstream_bypass | restored |
| 10 | profile load: upstream_bypass validation removed | 1 red: profile::neth03_profile_rejects_malformed_no_proxy_and_upstream_bypass | restored |
| 11 | upstream_bypass port check disabled | 1 red: profile::neth03_profile_rejects_malformed_no_proxy_and_upstream_bypass | restored |
| 12 | build_proxy_config_from_flags swallows the deny Err (fail-open class) | 1 red: proxy_runtime::build_proxy_config_rejects_malformed_deny_entry_on_its_own | restored |
| 13 | partition_allow_domain swallows the allow Err (fail-open class) | 1 red: proxy_runtime::build_proxy_config_preserves_deny_ports_and_rejects_allow_host_port | restored |
| 14 | prepare_proxy_launch_options: validation call removed | 2 red: proxy_runtime::prepare_proxy_launch_options_rejects_allow_domain_host_port_flag, proxy_runtime::prepare_proxy_launch_options_rejects_malformed_deny_domain_flag | restored |
| 15 | embedded network-policy.json: host:port allow entry injected | 3 red: embedded_network_policy_entries_all_parse_under_core_grammar, test_resolve_developer_profile, test_resolve_minimal_profile | restored |

### Suite gaps (NETH-03 CLI surfaces)

One gap found and closed during this pass: row 12 (deny Err swallowed in `build_proxy_config_from_flags`) was initially masked by the earlier `validate_user_domain_lists` call; test `build_proxy_config_rejects_malformed_deny_entry_on_its_own` (commit after e222445a) was added and row 12 is red on it. Known untested seam: the `sandbox_prepare.rs` early validation call and the manifest `allow_domains` call have no direct unit test (preparing a full sandbox is not unit-testable here); both delegate to the shared `validate_user_domain_lists`, which rows 4, 5 and 14 cover, and the same lists are re-validated by `prepare_proxy_launch_options` (row 14) and `build_proxy_config_from_flags` (rows 12, 13).

### End state (NETH-03 CLI surfaces)

`git status --porcelain crates/` printed nothing after the last row. Gates: `cargo fmt --all -- --check` ok; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` ok on the Windows host; cross clippy results recorded in 122-06-SUMMARY.md.

## NETH-05 CLI (proxy_runtime.rs, proxy_command.rs)

### Pre-change RED proof

Run on the pre-change fork (plus the mechanical `pub(crate)` on `verify_profile_packs`): `cargo test -p nono-sandbox-cli --bin nono proxy_runtime::` ran 46 tests, 42 passed, 4 failed; `proxy_command::` ran 15, 14 passed, 1 failed.

RED on assertion (impl-absent):
- proxy_runtime::tests::block_net_with_upstream_proxy_flag_is_hard_error (got BlockAll)
- proxy_runtime::tests::block_net_with_profile_upstream_proxy_is_hard_error (got BlockAll)
- proxy_runtime::tests::profile_network_block_with_profile_upstream_proxy_is_hard_error (got ProxyFiltered)
- proxy_runtime::tests::profile_network_block_with_upstream_proxy_flag_is_hard_error (got ProxyFiltered)
- proxy_command::tests::proxy_profile_with_unverified_pack_is_refused (profile loaded, routes read)

Green controls on the pre-change tree (expected): block_net_with_allow_domain_still_warns_and_blocks_all, block_net_alone_is_block_all, proxy_profile_without_packs_keeps_credential_routes, proxy_profile_route_is_load_validated.

### D-04 exceptions

D-23 (#1497 ALREADY SAFE): `credential_only_config_keeps_allow_all_filter` and `credential_route_upstream_is_not_added_to_active_allowlist` are green on the pre-change fork by design and excepted from RED-first; row 8 below is their control.

### Perturbation rows (NETH-05 CLI, impl commit c908534b)

Selectors on the restored tree: `proxy_runtime::` 46 tests, `proxy_command::` 15 (`cargo test -p nono-sandbox-cli --bin nono -- proxy_runtime:: proxy_command::`, 61 total). Each row edited one symbol, ran both selectors, then `git checkout -- <file>`; `git status --porcelain crates/` was empty after every row.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | prepare_proxy_launch_options: condition drops the `--block-net` arm | 2 red: block_net_with_profile_upstream_proxy_is_hard_error, block_net_with_upstream_proxy_flag_is_hard_error | restored |
| 1b | condition drops the profile `network.block` arm | 2 red: profile_network_block_with_profile_upstream_proxy_is_hard_error, profile_network_block_with_upstream_proxy_flag_is_hard_error | restored |
| 2 | drops the profile `upstream_proxy` source arm | 2 red: block_net_with_profile_upstream_proxy_is_hard_error, profile_network_block_with_profile_upstream_proxy_is_hard_error | restored |
| 2b | drops the `--upstream-proxy` flag arm | 2 red: block_net_with_upstream_proxy_flag_is_hard_error, profile_network_block_with_upstream_proxy_flag_is_hard_error | restored |
| 3 | hard error downgraded (Err never returned, falls to old BlockAll/ProxyFiltered) | 4 red: all four `*_is_hard_error` tests | restored |
| 4 | error text loses `--upstream-proxy` | 2 red: block_net_with_upstream_proxy_flag_is_hard_error, profile_network_block_with_upstream_proxy_flag_is_hard_error | restored |
| 4b | error text loses `--block-net` | 2 red: block_net_with_profile_upstream_proxy_is_hard_error, block_net_with_upstream_proxy_flag_is_hard_error | restored |
| 5 | build_launch_options: verify_profile_packs call removed | 1 red: proxy_command::proxy_profile_with_unverified_pack_is_refused | restored |
| 6 | verify call relocated after the custom_credentials read | 1 red: proxy_profile_with_unverified_pack_is_refused (see gap: this row is invalid as an ordering proof) | restored |
| 7 | control: block-net + allow_domain warn path turned into an error | 1 red: block_net_with_allow_domain_still_warns_and_blocks_all | restored |
| 8 | D-23 control: credential route upstream hosts added to allowed_hosts (the widening upstream would do) | 2 red: credential_only_config_keeps_allow_all_filter, credential_route_upstream_is_not_added_to_active_allowlist | restored |

### Suite gaps (NETH-05 CLI)

- Row 6: ordering of the gate relative to the credential read is not observable by any test, because both orderings return the same Err. The scratch edit had to neuter the call (the profile is partially moved by `let net = loaded.network`, so a real post-read call does not compile), so it only re-proves row 5. Ordering is a structural property: the call sits immediately after `profile::load_profile` and the compiler enforces that `loaded.packs`/`&loaded` are used before `loaded.network` is moved out. Accepted.
- The `/`-in-credential (CR-01) rule is enforced by nono-proxy at credential load (needs the secret), not at profile load; D-15 test `proxy_profile_route_is_load_validated` covers the profile-load validator (url_path without path_pattern) and the proxy-side rules are covered by existing nono-proxy tests.

### End state (NETH-05 CLI)

`git status --porcelain crates/` printed nothing after the last row. Gates: `cargo fmt --all -- --check` ok; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` ok; cross clippy x86_64-unknown-linux-gnu exit 0; cargo-zigbuild clippy x86_64-apple-darwin (SDKROOT unset) exit 0.

## NETH-05 proxy (oauth2.rs, config.rs, server.rs)

### Pre-change RED proof

Selector: `cargo test -p nono-sandbox-proxy --lib -- oauth2:: network_audit_toggle enable_network_audit` ran 27 tests (23 passed, 4 failed) on the pre-change fork (config field present only as an unconsumed stub). The `oauth2::` module alone runs 25 tests; the audit toggle test lives in `server::tests` (there is no `audit::` test selector hit for it), so the selector used for the toggle is `server::tests::network_audit_toggle_controls_audit_log_allocation`.

Failed on assertion (RED):
- oauth2::tests::chunked_client_credentials_token_response_is_decoded (invalid JSON: chunk framing parsed as body)
- oauth2::tests::chunked_jwt_bearer_token_response_is_decoded (same)
- oauth2::tests::chunked_malformed_and_truncated_token_responses_fail_without_echo (mislabelled body was ACCEPTED as a token)
- server::tests::network_audit_toggle_controls_audit_log_allocation (denial recorded although enable_network_audit=false)

### D-04 exceptions

- oauth2::tests::jwt_bearer_token_url_query_reaches_the_wire (#1913 ALREADY PRESENT, D-26): green on the pre-change fork by design, excepted from RED-first; row 8 is its control.
- oauth2::tests::chunked_oversize_token_response_is_rejected: characterization, green pre-change because the raw-size guard in read_http_response already rejects it.
- config::tests::enable_network_audit_defaults_to_true: green pre-change (the stub already carries the fail-secure default); it pins the default (row 5).

### Perturbation rows (NETH-05 proxy, impl commit 4a44bccf)

Selector on the restored tree: `cargo test -p nono-sandbox-proxy --lib` runs 447 tests (all pass); CLI row 7 uses `cargo test -p nono-sandbox-cli --bin nono -- proxy_runtime:: proxy_command::` (62 tests). Each row made one scratch edit, ran the selector, then `git checkout -- <file>`; `git status --porcelain crates/` was empty after every row. Because both exchange paths share `token_response_body`, rows 1 and 1b bypass the helper at ONE call site (raw body after the header separator, no chunk decode); row 1c disables chunk detection inside the helper.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | exchange_token bypasses token_response_body (no chunk decode) | 3 red: chunked_client_credentials_token_response_is_decoded, chunked_malformed_and_truncated_token_responses_fail_without_echo, wr02_oauth2_error_body_not_logged (status check lost too) | restored |
| 1b | exchange_assertion_for_token bypasses the helper | 3 red: chunked_jwt_bearer_token_response_is_decoded, chunked_malformed_and_truncated_token_responses_fail_without_echo, wr02_jwt_assertion_error_status_body_not_echoed | restored |
| 1c | helper: `if true \|\| !headers.chunked` (chunked ignored, both paths) | 3 red: both chunked_*_is_decoded tests and chunked_malformed_and_truncated_token_responses_fail_without_echo | restored |
| 2 | helper: decoded MAX_TOKEN_RESPONSE check disabled | none (GAP, see below) | restored |
| 3 | malformed-chunk error interpolates the raw body | 1 red: chunked_malformed_and_truncated_token_responses_fail_without_echo | restored |
| 4 | malformed/truncated chunk decode error swallowed (falls back to raw body) | 1 red: chunked_malformed_and_truncated_token_responses_fail_without_echo | restored |
| 5 | ProxyConfig Default and serde default flipped to `enable_network_audit: false` | 7 red: config::tests::enable_network_audit_defaults_to_true plus 6 server tests that drain audit events (forward_http_denied_host_returns_403_and_audits, forward_http_allowed_host_is_forwarded, ...) | restored |
| 6 | server.rs start(): always allocates the audit log (ignores the flag) | 1 red: server::tests::network_audit_toggle_controls_audit_log_allocation | restored |
| 7 | proxy_runtime.rs: `proxy_config.enable_network_audit = !proxy.audit_disabled` removed | 1 red: proxy_runtime::tests::test_build_proxy_config_maps_audit_disabled_to_enable_network_audit | restored |
| 8 | D-04 control: exchange_assertion_for_token drops the query from path_with_query | 1 red: oauth2::tests::jwt_bearer_token_url_query_reaches_the_wire | restored |

### Suite gaps (NETH-05 proxy)

- Row 2: the decoded-size check is unreachable by construction. `read_http_response` already caps the RAW bytes at MAX_TOKEN_RESPONSE and a decoded chunked body is never larger than its framed raw form, so no test can drive decoded > MAX with raw <= MAX. The check is kept as defence in depth (cheap, and guards a future raw-cap change); accepted gap.
- No `Transfer-Encoding: chunked` + `Content-Encoding` handling was added (token endpoints return identity-encoded JSON; same assumption as before this plan).

### End state (NETH-05 proxy)

`git status --porcelain crates/` printed nothing after the last row. Gates: `cargo fmt --all -- --check` ok; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` ok; cross clippy x86_64-unknown-linux-gnu (cross) exit 0; cargo-zigbuild clippy x86_64-apple-darwin (SDKROOT unset) exit 0; `cargo build --workspace --all-targets` ok.

## NETH-05 rate limiting (rate_limit.rs, config.rs, reverse.rs)

### Pre-change RED proof

Stubs: `RouteRateLimiter::new` builds an empty limiter and `acquire_at` always returns `Allowed`; `validate_route_rate_limits` returns `Ok(())`; `ProxyConfig.route_rate_limits` exists (serde default, empty) and `ReverseProxyCtx.rate_limiter` is carried but never consulted.

- `cargo test -p nono-sandbox-proxy --lib rate_limit::`: 9 tests run, 6 FAIL on assertion (request_past_burst_is_delayed_when_token_is_near, request_past_burst_is_denied_when_token_is_far, tokens_refill_as_time_advances, refill_never_exceeds_burst, routes_have_independent_buckets, route_keys_are_normalized_like_route_prefixes). Green by design: burst_requests_are_allowed_immediately, unconfigured_route_is_never_limited, config_burst_defaults_to_rpm_capped.
- `config::` rate_limits_*: 8 run, 5 FAIL (zero_rpm, zero_burst, over_cap_rpm, over_cap_burst, unknown_route_key). Green by design: default-empty, valid config, normalized key.
- `reverse::` neth05_*: 3 run, 2 FAIL (neth05_limited_route_beyond_burst_gets_429_without_upstream, neth05_rate_limited_response_leaks_nothing_in_every_mode); neth05_unlimited_route_is_unaffected is green by design (control).
- `cargo test -p nono-sandbox-proxy --test spiffe_integration`: 6 passed.

### Perturbation rows (NETH-05 rate limiting, impl commit 908ec931 plus test commits f02527ce, 4ea9749a, 3618b94f)

Selector on the restored tree: `cargo test -p nono-sandbox-proxy --lib` runs 471 tests (all pass); `--test spiffe_integration` 6 tests. Each row made one scratch edit (driver script, exact-string replace), ran the selector, then `git checkout -- <file>`; `git status --porcelain crates/` was empty after every row. Red loci are `rate_limit::`, `config::`, `reverse::`, `server::`.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `acquire_at` always returns Allowed | 9 red: 6 rate_limit::tests (refill_never_exceeds_burst, request_past_burst_is_delayed_when_token_is_near, ..._denied_when_token_is_far, tokens_refill_as_time_advances, routes_have_independent_buckets, route_keys_are_normalized...) plus reverse::wr02_tests::neth05_delayed_request_waits_then_is_forwarded, neth05_rate_limited_response_leaks_nothing_in_every_mode, neth05_limited_route_beyond_burst_gets_429_without_upstream | restored |
| 2 | refill rate doubled (`interval_nanos / 2`) | 3 red: request_past_burst_is_delayed_when_token_is_near, request_past_burst_is_denied_when_token_is_far, neth05_delayed_request_waits_then_is_forwarded | restored |
| 3 | burst capacity ignored (`checked_mul(u32::MAX)`) | 9 red incl. refill_never_exceeds_burst, request_past_burst_is_delayed_when_token_is_near, neth05_limited_route_beyond_burst_gets_429_without_upstream | restored |
| 4 | Delayed window check removed (`else if true`, never denies) | 6 red: request_past_burst_is_denied_when_token_is_far, tokens_refill_as_time_advances, routes_have_independent_buckets, neth05_limited_route_beyond_burst_gets_429_without_upstream, neth05_rate_limited_response_leaks_nothing_in_every_mode, route_keys_are_normalized_like_route_prefixes | restored |
| 5 | Denied `retry_after` zero | 1 red: rate_limit::tests::request_past_burst_is_denied_when_token_is_far | restored |
| 6 | all routes share one bucket (`buckets.values().next()`) | 2 red: routes_have_independent_buckets, unconfigured_route_is_never_limited | restored |
| 7 | `validate_route_rate_limits` skips zero-rpm check | 1 red: config::tests::rate_limits_zero_rpm_rejected_naming_route_and_field | restored |
| 7a | skips zero-burst check | 1 red: config::tests::rate_limits_zero_burst_rejected | restored |
| 7b | skips over-cap rpm check | 1 red: config::tests::rate_limits_over_cap_rpm_rejected | restored |
| 7b2 | skips over-cap burst check | 1 red: config::tests::rate_limits_over_cap_burst_rejected | restored |
| 7c | skips unknown-route-key check (`.any(\|_r\| true)`) | 1 red: config::tests::rate_limits_unknown_route_key_rejected | restored |
| 8 | validator call removed from `server::start` | 1 red: server::tests::start_rejects_bad_route_rate_limits (spiffe_integration 6 pass) | restored |
| 9 | `handle_reverse_proxy` limiter call removed | 4 red: reverse::spiffe_gate_tests::reverse_handlers_rate_limit_after_gate_before_check_host, neth05_limited_route_beyond_burst_gets_429_without_upstream, neth05_rate_limited_response_leaks_nothing_in_every_mode, neth05_delayed_request_waits_then_is_forwarded | restored |
| 9b | `handle_spiffe_route` limiter call removed | 1 red: reverse_handlers_rate_limit_after_gate_before_check_host | restored |
| 9c | `handle_spiffe_assertion_credential` limiter call removed | 1 red: reverse_handlers_rate_limit_after_gate_before_check_host | restored |
| 10 | 429 audit reason also carries the session/phantom token (no-leak control) | 1 red: neth05_rate_limited_response_leaks_nothing_in_every_mode | restored |
| 11 | `handle_reverse_proxy` limiter moved AFTER `check_host(` (ordering control) | 1 red: reverse_handlers_rate_limit_after_gate_before_check_host (spiffe_integration stays green, see gaps) | restored |
| 12 | server ctx passes an empty limiter instead of `state.rate_limiter` | 1 red: server::tests::route_rate_limits_reach_the_reverse_handler_through_start | restored |
| 13 | server builds the limiter without `config.route_rate_limits` | 1 red: server::tests::route_rate_limits_reach_the_reverse_handler_through_start | restored |
| 14 | 429 omits the `Retry-After` header | 1 red: neth05_limited_route_beyond_burst_gets_429_without_upstream | restored |
| 15 | Delayed arm does not sleep | 1 red: neth05_delayed_request_waits_then_is_forwarded | restored |

### Suite gaps (NETH-05 rate limiting)

- Rows 12 and 13 were first GREEN (no test crossed config -> `start` -> handler). Closed by adding `route_rate_limits_reach_the_reverse_handler_through_start` (commit 3618b94f) and re-running both rows red.
- Rows 9b, 9c, 11: the SPIFFE handlers cannot be driven without a live SPIRE agent, so enforcement at those two sites and the ordering rule are pinned by the source-scan test `reverse_handlers_rate_limit_after_gate_before_check_host` (one gate call per handler, forward-path gate < rate limit < `check_host(`), mirroring the existing spiffe_gate_tests style. spiffe_integration.rs does not enumerate `handle_reverse_proxy`, so row 11 is red only in the new scan; the literal check_host-before-mint ordering it enforces is untouched and stays green.
- Accepted: the checked-arithmetic fallbacks (`checked_add` overflow, `checked_mul` overflow) are unreachable with validated inputs (interval <= 60 s, burst <= 600) and have no dedicated row.

### End state (NETH-05 rate limiting)

`git status --porcelain crates/` printed nothing after the last row. Gates: `cargo fmt --all -- --check` ok; `cargo test -p nono-sandbox-proxy` 471 + 4 + 6 passed; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` ok; `cargo build --workspace --all-targets` ok; cross clippy x86_64-unknown-linux-gnu (cross) exit 0; cargo-zigbuild clippy x86_64-apple-darwin (SDKROOT unset) exit 0; `cargo check` in `../nono-py` exit 0.

## NETH-05 rate limiting CLI plumbing

### nono-py baseline (pre-plan-10)

`cargo check` in `../nono-py` (branch 44-broker-ffi-lockstep, 55c9509): exit 0 (Checking nono-sandbox-proxy, nono-py; Finished). Cargo.lock rewrite reverted; `git status --porcelain` clean. Expected green after plans 08/09 fixed the ProxyConfig literal.

### Pre-change RED proof

Stub: `rate_limit: Option<RouteRateLimitConfig>` field on `CustomCredentialDef` (parsed, not validated, not mapped, not in schema). `cargo test -p nono-sandbox-cli --bin nono neth05` : 4 passed, 5 failed. Red on assertion:
- profile::tests::neth05_profile_rate_limit_rejects_out_of_range_values
- profile::tests::neth05_profile_rate_limit_error_never_leaks_credential_text
- profile::tests::neth05_profile_rate_limit_validate_function_rejects_bad_limit
- profile::tests::neth05_schema_accepts_rate_limit_and_rejects_unknown_keys
- proxy_runtime::tests::neth05_profile_rate_limit_maps_into_proxy_config
Green on the stub (parse/serde behavior already enforced by the proxy type): neth05_profile_rate_limit_parses_and_defaults_burst, neth05_profile_rate_limit_rejects_unknown_and_negative, neth05_profile_without_rate_limit_leaves_map_empty, neth05_rate_limit_for_inactive_credential_is_not_mapped.

### Perturbation rows (NETH-05 rate limiting CLI plumbing)

Selectors per row: `cargo test -p nono-sandbox-cli --bin nono profile::` (345 tests at end state) and `proxy_runtime::` (50). Each row applied one edit, ran both, then `git checkout -- <file>`; `git status --porcelain crates/` was empty after every row.

| Row | Perturbation (symbol) | Result | State |
|-----|-----------------------|--------|-------|
| 1 | validate_custom_credential_rate_limit skips zero-rpm check | 5 red: neth05_profile_rate_limit_rejects_out_of_range_values, ..._error_never_leaks_credential_text, ..._validate_function_rejects_bad_limit, ..._rejected_on_bytes_loader, ..._rejected_on_raw_file_loader | restored |
| 1b | skips zero-burst check | 1 red: neth05_profile_rate_limit_rejects_out_of_range_values | restored |
| 1c | skips over-cap rpm check | 2 red: neth05_profile_rate_limit_rejected_by_finalize, neth05_profile_rate_limit_rejects_out_of_range_values | restored |
| 1c2 | skips over-cap burst check | 1 red: neth05_profile_rate_limit_rejects_out_of_range_values | restored |
| 2 | validation removed from parse_profile_bytes (pack/bytes loader) | 1 red: neth05_profile_rate_limit_rejected_on_bytes_loader | restored |
| 2b | validation removed from parse_profile_file | 1 red: neth05_profile_rate_limit_rejected_on_raw_file_loader | restored |
| 2c | validation removed from finalize_profile (platform_overrides/extends path) | 1 red: neth05_profile_rate_limit_rejected_by_finalize | restored |
| 3 | mapping into route_rate_limits dropped in build_proxy_config_from_flags | 1 red: proxy_runtime::tests::neth05_profile_rate_limit_maps_into_proxy_config | restored |
| 4 | map key derived from wrong prefix (`{name}-x`) | 1 red: proxy_runtime::tests::neth05_profile_rate_limit_maps_into_proxy_config | restored |
| 5 | error text appends credential_key (no-leak control) | 1 red: neth05_profile_rate_limit_error_never_leaks_credential_text | restored |
| 6 | deny_unknown_fields removed from nono-proxy RawRouteRateLimit | 1 red: neth05_profile_rate_limit_rejects_unknown_and_negative | restored |
| 6b | deny_unknown_fields removed from CustomCredentialDef | 1 red: neth05_misspelled_rate_limit_key_is_a_load_error (see gaps) | restored |
| 7 | schema RouteRateLimitConfig additionalProperties loosened | 1 red: neth05_schema_accepts_rate_limit_and_rejects_unknown_keys | restored |
| 7b | schema requests_per_minute minimum lowered to 0 | 1 red: neth05_schema_accepts_rate_limit_and_rejects_unknown_keys | restored |
| 8 | merge_custom_credential_def drops base rate_limit | 1 red: neth05_merge_inherits_base_rate_limit | restored |

### Suite gaps (NETH-05 rate limiting CLI plumbing)

- Row 2/2b/2c: each load path is individually pinned by a direct-call test; the redundancy between loaders hid single-site removal behind `load_profile_from_path` until tests called each loader directly.
- Row 6b was first GREEN (no test for an unknown/misspelled key beside `rate_limit`, which would silently leave the route unlimited). Closed by `neth05_misspelled_rate_limit_key_is_a_load_error` (commit 2b8e353b) and the row re-run red.
- Row 1c2 (burst over-cap) is pinned only by the combined loop test, which reports one name.
- Not covered by a row: the inactive-credential skip (test exists, `neth05_rate_limit_for_inactive_credential_is_not_mapped`).

### End state (NETH-05 rate limiting CLI plumbing)

`git status --porcelain crates/` empty. Gates: `cargo fmt --all -- --check` ok; `profile::` 345 passed, `proxy_runtime::` 50 passed, `network_policy::` 55 passed; `cargo build --workspace --all-targets` ok; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` ok; cross clippy x86_64-unknown-linux-gnu exit 0; cargo-zigbuild clippy x86_64-apple-darwin (SDKROOT unset) exit 0; `cargo check` in `../nono-py` exit 0, `git -C ../nono-py status --porcelain` empty (Cargo.lock reverted).

## End state (phase gate before the sigstore bump, plan 11)

Tree as of plan 10 (sigstore still 0.8), no edits to `crates/` during the gate. `git status --porcelain crates/` empty. No revert commits in `387abf07..HEAD`.

- `cargo fmt --all -- --check`: exit 0.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: exit 0.
- `cargo audit`: exit 0, no vulnerabilities, only the five known unmaintained warnings (async-std, fxhash, paste, rustls-pemfile, unsafe-libyaml). No audit ignore added (D-21, D-25).
- `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: exit 0. `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset): exit 0.
- `cargo test --workspace --all-targets` (fail-fast stops at the first failing binary, so the sweep was re-run with `--no-fail-fast`; the sweep stalls in `env_vars` and was killed by the 55 minute timeout, then the remaining binaries were run one at a time with a 240 s timeout each):
  - nono-ffi lib 51 passed; nono lib 892 passed; `capability_manifest_schema` 40; `manifest_types` 18.
  - nono-sandbox-proxy (`--all-targets`): lib 471 + `payload_surface_scan` 4 + `spiffe_integration` 6, all passed, run 5 times in a row with no failure (no flake reproduced).
  - nono-sandbox-cli `--bin nono`: 1814 passed / 10 failed in run 1, 1815 passed / 9 failed in run 2. All failures are the known Windows baseline set: 6 `config::`, `audit_session::...discover_sessions_does_not_warn_when_legacy_audit_root_is_empty`, `profile_cmd::...test_init_allowed_when_pack_has_same_short_name`, `exec_strategy::labels_guard::...non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap`; the tenth, `output::...attestation_downgrade_banner_cold_vs_warm_dedup_marker_latency`, is timing-flaky (failed in run 1, passed in run 2).
  - nono-sandbox-cli integration binaries: all passed except `audit_attestation` (2 failed: both invoke `/bin/pwd`, "cannot find binary path" on Windows) and `env_vars` (the `windows_run_*` live-run tests hang then fail; with `--skip windows_run_` the binary passes 29, 4 ignored). Both were reproduced at the phase base `387abf07` in a scratch worktree (same two `audit_attestation` failures; `windows_run_smoke_validates_stdout_stderr_and_exit_code` fails after ~290 s). Not regressions.
  - Doc tests: 10 passed, 0 failed.
- D-04 exceptions (tests green by design before the change, with perturbation rows proving them): `credential_only_config_keeps_allow_all_filter` and `credential_route_upstream_is_not_added_to_active_allowlist` (#1497), and `jwt_bearer_token_url_query_reaches_the_wire` (#1913).
- Cross-container note: the cross container has no python, so python-dependent tests (e.g. `socket_access_run`) silently skip there.

## NETH-07 golden fixtures (sigstore_golden.rs)

Exception (D-04): `crates/nono/tests/sigstore_golden.rs` is a characterization test, green on the 0.8 stack by design (D-20(a)); the rows below prove it is not vacuous. Fixture-byte perturbations, sequential, restored with `git checkout --` (no source edits; `git status --porcelain crates/` empty afterwards).

| # | Scratch edit (fixture) | Red tests | Restore |
|---|---|---|---|
| 1 | one byte flipped inside the DSSE signature of `keyed.bundle.json` | 2 red of 5: keyed_golden_bundle_verifies_with_spki, keyed_golden_negative_controls_fail | restored (5 green again) |
| 2 | one byte flipped in `keyless.artifact` | 2 red of 5: keyless_golden_bundle_verifies_against_public_good_root, keyless_golden_negative_controls_fail | restored (5 green again) |
| 3 | (plan 13, sigstore 0.15.0 tree) one byte flipped inside the DSSE signature of `keyed.bundle.json` | 1 red of 5: keyed_golden_bundle_verifies_with_spki | restored via `git checkout --`, `git status --porcelain crates/` empty |
| 4 | (plan 13) one byte flipped in `keyless.artifact` | 1 red of 5: keyless_golden_bundle_verifies_against_public_good_root | restored via `git checkout --`, `git status --porcelain crates/` empty |
| 5 | (plan 13) `verify_bundle_keyed`: `.skip_tlog_unsafe()` added to the PublicKeyVerificationPolicy (verification loosened) | 1 red of 5: keyed_golden_bundle_rejected_by_verify_bundle_keyed_fail_closed (194 trust:: lib tests stayed green, so the golden test is the only guard) | restored via `git checkout --`, `git status --porcelain crates/` empty |
| 6 | (plan 13) `extract_signer_identity` fail-closed wildcard arm changed from the `TrustVerification` error to `Ok(SignerIdentity::Keyed{..})` | 0 red (194 trust:: lib + 5 golden stayed green) | restored via `git checkout --`, `git status --porcelain crates/` empty |

Row 6 is a SUITE GAP that cannot be closed by a test: `VerificationMaterialContent` is `#[non_exhaustive]` in sigstore-types 0.15 and an unknown material kind cannot be constructed or deserialized from outside that crate (unknown JSON fields fail to parse before reaching the match). The wildcard arm is required by the compiler and is unreachable at 0.15.0; it is a forward-compat guard that only fires if a later sigstore release adds a variant and the arm is not revisited. Reviewed by inspection (it returns an error, never an identity).

## NETH-07 nono-py override golden vector (src/override.rs `golden_vector`, plan 14)

Exception (D-04): the three `golden_vector` tests in `../nono-py/src/override.rs` are characterization tests of a vector minted on sigstore 0.8, green by design on 0.15.0 (D-20(a)).

| # | Scratch edit | Red tests | Restore |
|---|---|---|---|
| 7 | (nono-py) `verify_ecdsa_digest` made to discard the `verify_prehashed` result and return `Ok(())` | 2 red of 3: golden_vector_flipped_signature_byte_is_bad_signature, golden_vector_flipped_digest_byte_is_bad_signature (the positive test stays green, as expected) | restored via `git checkout -- src/override.rs`; nono-py tree clean |
| 8 | the flipped-signature and flipped-digest tests ARE the byte-flip rows requested by the plan: each flips one byte of the committed vector and requires `BadSignature` | n/a (negative controls) | n/a |

## End state (final, plan 14)

- `git status --porcelain crates/`: empty. No `crates/` change after plan 13's bump commit c5b4e56e, so the plan-11 full-suite run plus plan 13's gate counts stand; no re-run needed.
- NETH-07 perturbation rows: 8 (rows 1-6 core golden fixtures, rows 7-8 nono-py override vector).
- D-04 exceptions (tests green by design, each with perturbation rows): `credential_only_config_keeps_allow_all_filter`, `credential_route_upstream_is_not_added_to_active_allowlist`, `jwt_bearer_token_url_query_reaches_the_wire`, the golden characterization tests in `crates/nono/tests/sigstore_golden.rs` (5), and the nono-py `golden_vector` tests (3).
- No revert commits in `387abf07..HEAD` (`git log --oneline | grep -i revert` empty). The sigstore bump landed on its first-choice version, so no step-down was needed.
- `cargo audit` (main workspace): exit 0, no vulnerabilities, 5 unmaintained warnings.
