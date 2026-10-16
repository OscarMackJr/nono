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
