# Phase 125 Perturbation Evidence

Plan 125-10 (APPR-01, APPR-02, APPR-03, APPR-04). Format follows `124-PERTURBATION-EVIDENCE.md`: a Windows-host section per requirement, then a Linux-container section, then the test-to-perturbation reconciliation.

**Totals.** 114 perturbation rows: 75 host (Windows) rows and 39 container rows (not counting the non-row C37 and the baseline run). 106 new or kept tests reconciled, 106 mapped, 0 unmapped.

**SURVIVED (13 rows, each with a reason below; 5 gap tests committed, 1 test deleted).** A row counts as SURVIVED when the test it was written to catch stayed green.

- Host 21 (`suggested_flag_drive_root` green), 22 (all 47 green), 22c (`suggested_flag_home_child`, `suggested_flag_users_parent` green), 24 and 24c (`guard_verbatim_prefix_normalized_both_sides` green), 24b (all green). Cause: every sensitive-root class in `is_over_broad_parent` is refused by two or three independent routes in the fake roots (a drive root is an ancestor of home; home is an ancestor of AppData and of the protected `.nono` root). Gap tests added: `guard_home_parent_refused_by_home_root_alone`, `guard_drive_root_refused_without_a_root_beneath_it` (Windows), `guard_verbatim_home_root_normalized_without_protected_roots`; each has `-rerun` rows that show it red. `suggested_flag_home_child`, `suggested_flag_users_parent` and `suggested_flag_drive_root` are shown red by row 22d (the whole guard disabled).
- Container C44b: the relay-wrapper scan reads two files only; a direct approval call in a third file went unnoticed. Gap test `backend_approval_calls_are_confined_to_the_dispatchers` (whole-tree scan, host-runnable); host row `44b-rerun` shows it red and naming `output.rs`.
- Container C-UBs: `unresolved_binary_dir_hint_is_not_a_root_grant` only calls the helper, never the exit-127 call site. Gap test `exit_127_binary_directly_under_filesystem_root_grants_the_file`; row C-127 shows it red.
- Container C21u: EQUIVALENT mutant on unix (`/` is an ancestor of every sensitive root); `guard_filesystem_root_unix` is proven by C22d instead.
- Container C45b, C45c, C45d, C-NETa: the formatter-local fallback `suggested_flag_for_hint` / `suggested_upgrade_flag_for_existing_capability` and the `format_grant_help` network term are not observed by any footer test (the footer reaches the same output through `query_ext::suggested_flag_for_remediation`). The behavior-critical guard (never restate a broad grant as a flag) is proven by C45/C45e; the fallback only picks message text. A test written to reach the fallback (`existing_broad_cwd_grant_prints_narrow_message`) was itself green under C45d, so it was deleted rather than kept as a test that cannot be shown to fail. Open item for the verifier: decide whether to remove the apparently unobserved fallback or give it a test.

**HUMAN-UAT only (no perturbation possible on this host).** (1) Live Windows console: that `FlushConsoleInputBuffer` on CONIN$ really discards type-ahead on conhost, that `WindowsConsole::drop` restores the console mode (row 5 perturbs only the `FakeConsole` restore seam), assumption A2 of plan 01. (2) Shared-console residual and the NoPty shell prompt. (3) Unix visual: PTY relay pause/resume on a real terminal (screen restore, alt-screen). (4) macOS runtime behavior (compile-only gates here). (5) C37: the Unix `tcflush` failure path has no injection seam; its fail-secure property rests on row 3.

## Protocol

- Preflight: `git diff --quiet -- crates/` true before every row (the runner aborts a row on a dirty tree). Outside `crates/` only the untracked charter file existed.
- One scratch edit per row, located by symbol and applied by an exact-string replacement script that aborts unless the old text matches exactly once (binary mode, CRLF aware); then the named selector; then `git checkout -- <that file>`; then `git diff --quiet -- crates/` and `git status --porcelain crates/` re-checked (`tree=clean` in the runner log). No mutated tree was ever committed.
- A row counts only when the mutated build compiled and the named test failed on an assertion (panic text quoted where informative). Rows are strictly sequential; nothing else edited `crates/` while one ran (gap-test edits happened between runs and were committed before the next row). A SURVIVED row got a gap test in a separate test-only commit and a `-rerun` row.
- Selectors use `cargo test -p nono-sandbox-cli --bin nono -- <filters>` ("bin") and `cargo test -p nono-sandbox --lib -- <filters>` ("lib"); crate names are `nono-sandbox` and `nono-sandbox-cli`. Every counted selector ran >= 1 test (the count is in each row). Three early runs were discarded and re-run because their selector ran 0 tests or was malformed (module-qualified filters `terminal_prompt::consent` and `sandbox_state::tests::deny_paths` do not match the real test paths; two positional filters for rows 10 and 11), as rows `7r`, `8r`, `S1r`, `10`, `11`.
- Container batches: see the container section. A hang hazard was found and avoided: the first version of mutation C-B4 called `proxy_master_to_client()` twice and blocked on an idle socket pair; that run was killed (the container Cmd was inspected before `docker kill`), the files restored, and the mutation replaced by the non-blocking recursive form.
- Baseline: the 9 pre-existing Windows `--bin nono` failures are outside every selector; the final full run shows exactly those 9.

## Suite gaps found and closed

| Row | Mutation that survived | Gap test (commit) |
|---|---|---|
| 22 / 22c | home chain removed (home parent still refused through AppData and the protected root) | `guard_home_parent_refused_by_home_root_alone` (83400e45), row 22-rerun red |
| 21 | drive-root structural check removed (a drive root is an ancestor of the fake home) | `guard_drive_root_refused_without_a_root_beneath_it` (Windows, 83400e45), row 21-rerun red |
| 24 / 24b / 24c | verbatim stripping removed (the protected-root overlap refuses the same paths) | `guard_verbatim_home_root_normalized_without_protected_roots` (054490e9, extended to both directions in 01f7a9c6), rows 24b-rerun, 24b-rerun2, 24c-rerun red |
| C44b | direct approval call in a third file | `backend_approval_calls_are_confined_to_the_dispatchers` (83400e45), row 44b-rerun red |
| C-UBs | exit-127 call site of the over-broad grant helper | `exit_127_binary_directly_under_filesystem_root_grants_the_file` (83400e45), row C-127 red |

## APPR-01 (host: Windows)

| # | Scratch edit (symbol) | Selector / red tests | Restore |
|---|---|---|---|
| 1 | `terminal_prompt::run_consent_prompt`: the `c.discard_pending_input()?` step deleted | `terminal_prompt::`: bin 18 run, 5 red: flush_failure_denies, event_order_is_pinned, header_written_inside_session, full_multiline_prompt_is_one_write_after_flush, queued_yes_before_arm_is_discarded | restored, tree clean |
| 2 | `run_consent_prompt`: `sleep(delay)` and `discard_pending_input` swapped (flush before the delay) | `terminal_prompt::`: bin 18 run, 2 red: event_order_is_pinned, header_written_inside_session | restored, tree clean |
| 3 | `run_consent_prompt`: flush `c.discard_pending_input()?` -> `let _ = c.discard_pending_input();` | `terminal_prompt::`: bin 18 run, 1 red: flush_failure_denies | restored, tree clean |
| 4 | `run_consent_prompt`: arm `c.arm()?` -> `let _ = c.arm();` | `terminal_prompt::`: bin 18 run, 1 red: arm_failure_denies_without_reading | restored, tree clean |
| 5 | `FakeConsole` `Drop`: the `restore` event push removed (seam row: the production `WindowsConsole::drop` cannot run without a live console, see HUMAN-UAT) | `terminal_prompt::`: bin 18 run, 4 red: event_order_is_pinned, header_written_inside_session, mode_restored_on_error_and_panic, session_drop_restores_console_before_releasing_held_output | restored, tree clean |
| 6 | `is_affirmative_response`: the empty string added to the accepted set | `terminal_prompt::`: bin 18 run, 1 red: affirmative_requires_explicit_yes | restored, tree clean |
| 7r | `output.rs` (a file on no allowlist): production fn calling `std::io::stdin().read_line(..)` added | `consent_prompts_route_through_helper`: bin 1 run, 1 red: consent_prompts_route_through_helper | restored, tree clean |
| 8r | `learn_runtime.rs`: `read_consent_line("Continue? [y/N]")` -> `"Continue? [Y/n]"` (default-yes literal re-added) | `consent_prompts_route_through_helper`: bin 1 run, 1 red: consent_prompts_route_through_helper | restored, tree clean |
| 8b | `terminal_approval::request_capability`: `eprint!("{prompt}")` added before the helper call (D-38) | `terminal_approval::tests::prompt_text`: bin 1 run, 1 red: prompt_text_goes_whole_to_helper_and_is_not_printed_early | restored, tree clean |
| 8c | `run_consent_prompt`: the full prompt write moved before `discard_pending_input` | `terminal_prompt::`: bin 18 run, 3 red: event_order_is_pinned, full_multiline_prompt_is_one_write_after_flush, header_written_inside_session | restored, tree clean |
| 9 | `terminal_approval::request_capability`: the "No terminal available ..." denial reason text changed to "Denied by policy" | `terminal_approval::tests::windows_no_console`: bin 1 run, 1 red: windows_no_console_denies_gracefully | restored, tree clean |
| V1 | `terminal_prompt` scan `format_violations`: the offending file name dropped from the message | `consent_scan_names_offending_file`: bin 1 run, 1 red: consent_scan_names_offending_file | restored, tree clean |

## APPR-02 (host: Windows)

| # | Scratch edit (symbol) | Selector / red tests | Restore |
|---|---|---|---|
| 10 | `request_ids::check_and_record`: the `len() >= MAX_TRACKED_REQUEST_IDS` branch deleted | `request_ids:: replay_cache_cap_denies`: bin 4 run, 2 red: exec_strategy::supervisor::capability_handler_tests::replay_cache_cap_denies, cap_denies_new_without_insert | restored, tree clean |
| 11 | `check_and_record`: `seen.insert(..)` added inside the cap branch before the error return | `request_ids:: replay_cache_cap_denies`: bin 4 run, 2 red: exec_strategy::supervisor::capability_handler_tests::replay_cache_cap_denies, cap_denies_new_without_insert | restored, tree clean |
| 10b | `check_and_record`: the `seen.contains(id)` duplicate branch deleted | `request_ids::`: bin 3 run, 2 red: duplicate_denied, cap_denies_new_without_insert | restored, tree clean |
| 12 | `exec_strategy_windows/supervisor.rs`: a production `seen_request_ids.contains(` call re-added | `request_ids::tests::dispatchers_use_shared_helper`: bin 1 run, 1 red: dispatchers_use_shared_helper | restored, tree clean |
| 13 | `nono::supervisor::generate_request_id`: every byte masked to zero (constant id) | `request_ids_unique_under_concurrency`: lib 1 run, 1 red: request_ids_unique_under_concurrency | restored, tree clean |

## APPR-03 and D-37 / D-38 (host: Windows)

| # | Scratch edit (symbol) | Selector / red tests | Restore |
|---|---|---|---|
| 14 | `OutputGate::write_child_output`: `if !st.prompt_active` -> `if !st.prompt_active || true` (write through while a prompt is live) | `terminal_prompt::`: bin 18 run, 3 red: output_gate_holds_during_prompt_and_flushes_after, output_gate_is_bounded_and_announces_drop, session_drop_restores_console_before_releasing_held_output | restored, tree clean |
| 15 | `write_child_output`: `MAX_HELD` bound removed (`room = usize::MAX`) | `terminal_prompt::`: bin 18 run, 1 red: output_gate_is_bounded_and_announces_drop | restored, tree clean |
| 16 | `PromptSession::begin`: `fresh_line` forced `false` | `terminal_prompt::`: bin 18 run, 1 red: output_gate_starts_prompt_on_fresh_line | restored, tree clean |
| 17 | `PromptSession::begin`: `PROMPT_LOCK.lock()` replaced by a fresh per-call leaked mutex | `terminal_prompt::`: bin 18 run, 1 red: prompts_do_not_interleave | restored, tree clean |
| 18 | `PromptSession::begin`: `if !all_parked` -> `if false && !all_parked` (timeout returns Ok) | `terminal_prompt::`: bin 18 run, 1 red: pump_handshake_times_out_and_denies | restored, tree clean |
| 19 | `exec_strategy_windows::supervisor::pump_step`: always `PumpAction::PollRead` | `pump_parks_during_prompt`: bin 1 run, 1 red: pump_parks_during_prompt | restored, tree clean |
| 20 | `start_logging`: the `write_child_output` call replaced by a raw `std::io::Write::write_all(stdout, ..)` | `start_logging_has_no_raw_console_write`: bin 1 run, 1 red: start_logging_has_no_raw_console_write | restored, tree clean |
| P1 | `write_child_output`: the pass-through `sink.write_all(buf)` removed when no prompt is live | `output_gate_passes_through_when_inactive`: bin 1 run, 1 red: output_gate_passes_through_when_inactive | restored, tree clean |
| 51 | `run_consent_prompt_in_session`: session started AFTER the prompt ran (header outside the session, D-38) | `header_written_inside_session`: bin 1 run, 1 red: header_written_inside_session | restored, tree clean |
| 52 | `run_consent_prompt_in_session`: console created before the session so the session drops first (held output released before restore) | `session_drop_restores_console_before_releasing_held_output`: bin 1 run, 1 red: session_drop_restores_console_before_releasing_held_output | restored, tree clean |
| G1 | `windows_console::guarded_mode`: the `ENABLE_ECHO_INPUT` term removed | `guarded_mode_forces_line_echo`: bin 1 run, 1 red: guarded_mode_forces_line_echo_processed_and_clears_raw_modes | restored, tree clean |
| 53 | `output::cwd_prompt_allowed`: `stdin_is_terminal && consent_available` -> `consent_available` (ignores piped stdin) | `cwd_prompt_skipped_when_stdin_piped`: bin 1 run, 1 red: cwd_prompt_skipped_when_stdin_piped | restored, tree clean |
| 53b | `cwd_prompt_allowed`: -> `stdin_is_terminal` (ignores consent availability) | `cwd_prompt_skipped_when_stdin_piped`: bin 1 run, 1 red: cwd_prompt_skipped_when_stdin_piped | restored, tree clean |
| 54 | `rollback_ui::review_prompt_allowed`: -> `consent_available` | `review_skipped_when_stdin_piped`: bin 1 run, 1 red: review_skipped_when_stdin_piped | restored, tree clean |
| 54b | `review_prompt_allowed`: -> `stdin_is_terminal` | `review_skipped_when_stdin_piped`: bin 1 run, 1 red: review_skipped_when_stdin_piped | restored, tree clean |

## APPR-04 (host: Windows)

| # | Scratch edit (symbol) | Selector / red tests | Restore |
|---|---|---|---|
| 21 | `query_ext::is_filesystem_root_path`: trailing `saw_root_part` -> `false` (drive-root case) | `query_ext::`: bin 47 run, 1 red: guard_unc_share_root | restored, tree clean |
| 21-rerun | same edit as row 21, after gap test `guard_drive_root_refused_without_a_root_beneath_it` | `guard_drive_root_refused_without_a_root_beneath_it`: bin 1 run, 1 red: guard_drive_root_refused_without_a_root_beneath_it | restored, tree clean |
| 22 | `is_over_broad_parent`: `.chain(roots.home.iter())` removed | `query_ext::`: bin 47 run, 0 red **SURVIVED** | restored, tree clean |
| 22-rerun | same edit as row 22, after gap test `guard_home_parent_refused_by_home_root_alone` | `guard_home_parent_refused_by_home_root_alone`: bin 1 run, 1 red: guard_home_parent_refused_by_home_root_alone | restored, tree clean |
| 22b | `is_over_broad_parent`: `.chain(roots.app_data.iter())` removed | `guard_appdata_roots`: bin 1 run, 1 red: guard_appdata_roots | restored, tree clean |
| 22c | `is_over_broad_parent`: both the home and app_data chains removed | `suggested_flag_home_child suggested_flag_users_parent guard_appdata_roots`: bin 3 run, 1 red: guard_appdata_roots | restored, tree clean |
| 22d | `is_over_broad_parent`: early `return false` after the unresolved check (guard never refuses) | `suggested_flag_home_child suggested_flag_users_parent suggested_flag_drive_root`: bin 3 run, 3 red: suggested_flag_home_child, suggested_flag_users_parent, suggested_flag_drive_root | restored, tree clean |
| 23 | `normalized_components`: `to_ascii_lowercase()` removed (case-sensitive compare) | `query_ext::`: bin 47 run, 1 red: guard_case_insensitive_components | restored, tree clean |
| 24 | `is_over_broad_parent`: `strip_verbatim_prefix(parent)` -> `parent.to_path_buf()` | `query_ext::`: bin 47 run, 1 red: guard_unc_share_root | restored, tree clean |
| 24b | `normalized_components`: `strip_verbatim_prefix(path)` -> `path` | `guard_verbatim_prefix_normalized_both_sides`: bin 1 run, 0 red **SURVIVED** | restored, tree clean |
| 24b-rerun | same edit as row 24b, after gap test `guard_verbatim_home_root_normalized_without_protected_roots` | `guard_verbatim_home_root_normalized_without_protected_roots`: bin 1 run, 1 red: guard_verbatim_home_root_normalized_without_protected_roots | restored, tree clean |
| 24b-rerun2 | same edit as row 24b, re-run after the gap test gained the verbatim-parent direction | `guard_verbatim_home_root_normalized_without_protected_roots`: bin 1 run, 1 red: guard_verbatim_home_root_normalized_without_protected_roots | restored, tree clean |
| 24c | `strip_verbatim_prefix` (windows): body -> `path.to_path_buf()` | `guard_verbatim_prefix_normalized_both_sides guard_unc_share_root`: bin 2 run, 1 red: guard_unc_share_root | restored, tree clean |
| 24c-rerun | same edit as row 24c, after the gap test gained the verbatim-parent direction | `guard_verbatim_home_root_normalized_without_protected_roots`: bin 1 run, 1 red: guard_verbatim_home_root_normalized_without_protected_roots | restored, tree clean |
| 25 | `is_over_broad_parent`: the `unresolved ||` term removed | `query_ext::`: bin 47 run, 1 red: guard_unresolved_roots_fail_closed_to_exact | restored, tree clean |
| 26 | `is_shell_safe_hostname`: `;` added to the accepted alphabet | `shell_safe_hostname`: bin 2 run, 1 red: shell_safe_hostname_rejects_metacharacters | restored, tree clean |
| 26b | `is_shell_safe_hostname`: `.` removed from the accepted alphabet | `shell_safe_hostname_accepts_strict_alphabet`: bin 1 run, 1 red: shell_safe_hostname_accepts_strict_alphabet | restored, tree clean |
| 27 | `output.rs` (not on `SUGGESTION_SITES`): production `format!("--allow {p}")` added | `suggestion_sites_are_guarded`: bin 1 run, 1 red: suggestion_sites_are_guarded | restored, tree clean |
| 28 | core `sandbox::windows::is_filesystem_root`: trailing `saw_root_part` -> `false` | `is_filesystem_root_classifies launch_hint_root_parent_suggests_read_file`: lib 2 run, 2 red: is_filesystem_root_classifies, launch_hint_root_parent_suggests_read_file | restored, tree clean |
| 28b | core `launch_coverage_hint`: `--read` -> `--allow` | `launch_hint_non_root_suggests_read_not_allow`: lib 1 run, 1 red: launch_hint_non_root_suggests_read_not_allow | restored, tree clean |
| 29 | core `diagnostic::codes::suggested_flag_parts`: directory case returns the parent of the denial path | `grant_path_remediation_is_exact_denial_path`: lib 1 run, 1 red: grant_path_remediation_is_exact_denial_path | restored, tree clean |
| 30 | `why_runtime::resolve_allowed_domains_with`: `resolve_network_profile(..)?` swallowed (`let Ok(..) else { return Ok(vec![]) }`) | `unknown_network_profile_is_an_error`: bin 1 run, 1 red: unknown_network_profile_is_an_error | restored, tree clean |
| 30b | `resolve_allowed_domains_with`: `load_network_policy(..)?` swallowed | `broken_network_policy_is_an_error`: bin 1 run, 1 red: broken_network_policy_is_an_error | restored, tree clean |
| 30c | `resolve_allowed_domains_with`: `domains.extend(resolved.hosts)` removed | `known_network_profile_still_resolves`: bin 1 run, 1 red: known_network_profile_still_resolves | restored, tree clean |
| 31 | `why_runtime::matching_deny_path`: result filtered to `None` | `filesystem_deny_short_circuits_before_query_path matching_deny_path`: bin 3 run, 2 red: filesystem_deny_short_circuits_before_query_path, matching_deny_path_exact_and_child | restored, tree clean |
| 31b | `matching_deny_path`: `Path::starts_with` -> string `starts_with` | `matching_deny_path`: bin 2 run, 1 red: matching_deny_path_sibling_not_matched | restored, tree clean |
| 32 | `query_ext::query_network`: the `AllowAll if !allowed.is_empty() || !denied.is_empty()` arm disabled (`if false`) | `allow_all_honours`: bin 2 run, 2 red: allow_all_honours_allowed_domain_list, allow_all_honours_denied_domains | restored, tree clean |
| 32b | `query_domain_filter`: `check_name(domain, Some(port))` -> `check_name(domain, None)` | `deny_domain_host_port_then_bare`: bin 1 run, 1 red: deny_domain_host_port_then_bare | restored, tree clean |
| 33 | core `CapabilitySet::scan_covering`: `if true || !covers(cap)` (nothing covers) | `scan_covering_returns_best_and_sufficient query_most_specific_grant_wins`: lib 2 run, 2 red: scan_covering_returns_best_and_sufficient, query_most_specific_grant_wins | restored, tree clean |
| 34 | `query_path_with_caps`: `#[cfg(not(windows))]` removed from the CLI union arm | `windows_keeps_single_cap_sufficiency union_rule_is_the_same_in_core_and_cli`: bin 2 run, 2 red: union_rule_is_the_same_in_core_and_cli, windows_keeps_single_cap_sufficiency | restored, tree clean |
| 34c | core `QueryContext::query_path`: `#[cfg(not(windows))]` removed from the union arm | `query_single_cap_insufficient_stays_denied_on_windows`: lib 1 run, 1 red: query_single_cap_insufficient_stays_denied_on_windows | restored, tree clean |
| 35 | `profile_save_target_overlaps_protected_root`: `resolve_path(path)` -> `path.to_path_buf()` | `protected_paths::`: bin 9 run, 1 red: overlap_normalizes_verbatim_both_sides | restored, tree clean |
| 35b | `profile_save_target_overlaps_protected_root`: `resolve_path(root)` -> `root.clone()` | `protected_paths::`: bin 9 run, 1 red: overlap_normalizes_verbatim_both_sides | restored, tree clean |
| 35c | `profile_save_target_overlaps_protected_root`: `parent_of_protected` forced `false` | `overlap_includes_parent_of_protected_root`: bin 1 run, 1 red: overlap_includes_parent_of_protected_root | restored, tree clean |
| N1 | `is_over_broad_parent`: `|| true` on the unresolved/empty early return (always refuses) | `guard_nested_project_dir_still_widens`: bin 1 run, 1 red: guard_nested_project_dir_still_widens | restored, tree clean |
| N2 | `is_filesystem_root_path` UNC branch: `segments <= 2` -> `false` | `guard_unc_share_root`: bin 1 run, 1 red: guard_unc_share_root | restored, tree clean |
| N4 | `is_over_broad_parent`: the protected-root overlap call replaced by `false` | `guard_protected_root_parent_and_child`: bin 1 run, 1 red: guard_protected_root_parent_and_child | restored, tree clean |
| N4b | `is_over_broad_parent`: the protected-root overlap call replaced by `false` (selector: the verbatim test) | `guard_verbatim_prefix_normalized_both_sides`: bin 1 run, 1 red: guard_verbatim_prefix_normalized_both_sides | restored, tree clean |
| N5 | `allow_domain_suggestion`: the `is_shell_safe_hostname` guard disabled (`if false`) | `allow_domain_suggestion_omitted_for_unsafe query_network_unsafe_host_yields_no_suggestion`: bin 2 run, 2 red: allow_domain_suggestion_omitted_for_unsafe, query_network_unsafe_host_yields_no_suggestion | restored, tree clean |
| S1r | `SandboxState.deny_paths`: `skip_serializing_if = "Vec::is_empty"` removed | `deny_paths_omitted_when_empty`: bin 1 run, 1 red: sandbox_state::domain_endpoint_state_tests::deny_paths_omitted_when_empty | restored, tree clean |
| S2 | `SandboxState::from_caps_with_denies`: `deny_paths` argument ignored (`Vec::new()`) | `deny_paths_round_trip from_caps_with_denies_records_paths`: bin 2 run, 2 red: sandbox_state::domain_endpoint_state_tests::deny_paths_round_trip, sandbox_state::domain_endpoint_state_tests::from_caps_with_denies_records_paths | restored, tree clean |
| CLI | `WhyArgs`: `--deny-domain` renamed to `--deny-domains` | `why_accepts_allow_and_deny_domain_flags`: bin 1 run, 1 red: cli::parser_tests::why_accepts_allow_and_deny_domain_flags | restored, tree clean |
| 44b-rerun | `output.rs`: production `.request_capability(` call added (class scan, host) | `backend_approval_calls_are_confined_to_the_dispatchers`: bin 1 run, 1 red: backend_approval_calls_are_confined_to_the_dispatchers | restored, tree clean |

## Container section (Linux, `cross test ... --target x86_64-unknown-linux-gnu`)

Every command below is `cross test -p nono-sandbox-cli --bin nono --target x86_64-unknown-linux-gnu -- <filters>` unless the row says `core` (`-p nono-sandbox --lib`). The filters of one command are listed in the row; each command ran >= 1 test (counts shown). Unix mutations are applied in BATCHES (one cross compile per batch is the expensive step), which is a deliberate deviation from "one edit per row": the mutations in a batch touch disjoint code and the batch's selector list was chosen so a red test can be attributed to exactly one mutation. Where two mutations in a batch could both turn the same test red, the row says so and a single-mutation run (XJ, XK, XE-XI below) resolved it. The tree was restored with `git checkout -- <each mutated file>` after every batch and `git diff --quiet -- crates/` plus `git status --porcelain crates/` were empty (the runner prints `tree=clean`).

Baseline: the five gap/new tests `exit_127_binary_directly_under_filesystem_root_grants_the_file`, `backend_approval_calls_are_confined_to_the_dispatchers`, `guard_home_parent_refused_by_home_root_alone` and the pre-existing `test_standard_footer_prefers_explicit_write_upgrade_for_read_only_cwd_write` ran green on Linux with no mutation (batch XG0: 5 run, 5 passed).

Batches: XBC = relay/approval mutations (C41, C43, C44a, C-B2, C-B4) + formatter/throttle/profile-save/union mutations (C45, C46, C-NB, C47, C48, C49, C-AP, C50); XD = prompt/ids mutations (C36, C36b, C38*, C39, C40, C44b, C49b, C21u) + (C-B3a, C45b, C-NET, C-UB); XH = C42a, C22d, C45e, C43b; XI = C42b; XE/XF/XG = formatter fallback investigation; XJ/XK = throttle attribution.

| # | Scratch edit (symbol) | Selector / red tests | Restore |
|---|---|---|---|
| C36 | `unix_console::discard_pending_input`: the `tcflush(..TCIFLUSH)` call replaced by `Ok(())` | XD cmd 1 (15 run, 8 red): `consent_reader_discards_early_input_and_accepts_fresh_response` (left "y", right "n": the queued answer was read) | restored, tree clean |
| C36b | `run_text_prompt`: the `discard_pending_input()?` step deleted | XD cmd 1: `text_prompt_discards_type_ahead_without_delay` (left "queued", right "alice") | restored |
| C37 | `UnixConsole` flush `?` -> `let _ =` | NOT a separate row: `UnixConsole::discard_pending_input` has no failure-injection seam (it calls `tcflush` on a real tty), and `run_consent_prompt` is the single algorithm shared with `FakeConsole`. The fail-secure property of the flush step is proven by row 3 (flush `?` -> `let _ =` turns `flush_failure_denies` red) | n/a |
| C38 | `profile_save_runtime::confirm_with`: result -> `input.trim().is_empty() \|\| is_affirmative_response(..)` | XD cmd 1: `confirm_empty_input_is_denied` (`"" must deny`) | restored |
| C38b | `confirm_typed_word_with`: empty input accepted | XD cmd 1: `confirm_typed_word_empty_input_is_denied` (`"" must deny`) | restored |
| C38c | `confirm_with`: `read(..)?` -> `read(..).unwrap_or_else(\|_\| "y")` | XD cmd 1: `confirm_read_failure_denies_by_error` (`assertion failed: confirm_with("p", err).is_err()`) | restored |
| C39 | `exec_strategy::unique_request_id`: id formatted from `nanos & 0`, `seq & 0` (constant). ALREADY SAFE perturbation | XD cmd 1: `unique_request_id_unique_under_concurrency` ("duplicate request id"). The plan's literal "remove the counter term" was NOT run: with 8 threads the nanosecond clock term alone can differ, so only the constant form is a reliable proof | restored |
| C40 | `open_url_runtime::open_url_request_id`: pid-derived `url-<pid>` form | XD cmd 1: `open_url_request_ids_are_random` (left "url-814", right "url-814") | restored |
| C41 | `PtyProxy::resume_terminal_after_prompt`: final `true` -> `false` | XBC cmd 1 (9 run, 5 red): `resume_terminal_after_prompt_reports_resumed_with_terminal_client` (`assertion failed: proxy.resume_terminal_after_prompt()`) | restored |
| C-B2 | `PtyProxy::pause_terminal_for_prompt`: the `relay_ready_master_output_once()` drain deleted | XBC cmd 1: `pause_drains_pending_output_before_leaving_relay` (`screen_plaintext().contains("output before prompt")`) | restored |
| C-B3a | `resume_terminal_after_prompt`: the `is_terminal` client guard deleted | XD cmd 2 (4 run, 3 red): `resume_terminal_after_prompt_is_noop_without_terminal_client` (`assertion failed: !proxy.resume_terminal_after_prompt()`) | restored |
| C-B4 | `relay_ready_master_output_once`: loops (`if proxy_master_to_client() { relay_ready_master_output_once() }`) instead of one chunk | XBC cmd 1: `relay_ready_master_output_once_processes_one_chunk` (`proxy.scrollback.len() < output.len()`) | restored |
| C42a | `relay_ready_master_output_once`: the `proxy_master_to_client()` read replaced by `let _ = ();` | XH (10 run, 9 red): `relay_ready_master_output_once_forwards_pending_output`, `relay_ready_master_output_once_processes_one_chunk` | restored |
| C42b | `relay_ready_master_output_once`: both readiness checks removed (an idle master is read) | XI (1 run, 1 red, 10.07 s): `relay_ready_master_output_once_does_not_block_when_idle` ("blocked on an idle master"). Run alone because the mutation leaves a blocked reader thread | restored |
| C43 | `request_approval_via_relay`: `resume_after_prompt()` only when `result.is_ok()` | XBC cmd 1: `approval_pauses_relay` (fail=true: left ["pause","backend"], right [..,"resume"]) | restored |
| C43b | `request_approval_via_relay`: backend not asked when `relay` is `None` | XH: `approval_without_relay_still_asks_backend` (left [], right ["backend"]) | restored |
| C44a | `supervisor_linux.rs`: a direct `.request_capability(` call added | XBC cmd 1: `approvals_route_through_relay_wrapper` ("direct approval in supervisor_linux.rs", left 1 right 0) | restored |
| C44b | `open_url_runtime.rs` (a file the relay-wrapper scan does not read): a direct `.request_capability(` call added | XD cmd 1: `approvals_route_through_relay_wrapper` stayed GREEN. **SURVIVED**: the scan reads only two files. Gap test `terminal_prompt::tests::backend_approval_calls_are_confined_to_the_dispatchers` added (commit 83400e45); host row `44b-rerun` (windows section) shows it red and naming `output.rs` | restored |
| C45 | `suggested_flag_for_existing_target_with`: the `is_over_broad_parent` early `None` disabled | XBC cmd 2 (18 run, 12 red): `existing_target_sensitive_root_returns_none` (left `Some("--write /home/nono-test-home")`, right None), `existing_broad_grant_prints_narrow_message` | restored |
| C45e | same function: `return None` unconditional | XH: `existing_narrow_grant_still_upgrades`, `existing_target_sensitive_root_returns_none` | restored |
| C45b | formatter `suggested_upgrade_flag_for_existing_capability`: result always the narrow-the-grant message | XD cmd 2 and XG (2 run each, 0 red): `test_standard_footer_prefers_explicit_write_upgrade_for_read_only_cwd_write` and `existing_narrow_grant_still_upgrades` both GREEN. **SURVIVED**. The footer reaches the grant-help line through `query_ext::suggested_flag_for_remediation` (row C45 turns it red); the formatter-local fallback `suggested_flag_for_hint` is not observed by any footer test. Its guard logic lives in `suggested_flag_for_existing_target`, which row C45 proves; the fallback only chooses message text, so no gap test was added | restored |
| C45c | same function: returns `Some("MUTANT-FLAG")` immediately | XE (2 run, 0 red): `existing_narrow_grant_still_upgrades`, `existing_broad_grant_prints_narrow_message` both GREEN. **SURVIVED** | restored |
| C45d | same function: fallback message -> empty string | XF (2 run, 1 red): only the gap test for row C-127 went red; `existing_broad_cwd_grant_prints_narrow_message` (a test written to reach this site) stayed GREEN, so it was deleted (commit with this plan). **SURVIVED** | restored |
| C46 | formatter footer: grant help gated on `has_observed_path_evidence \|\| true` | XBC cmd 2: `grant_help_requires_observed_path_evidence` | restored |
| C-NB | formatter `format_follow_up`: `steps.is_empty() && false` (bare "Next steps:" header) | XBC cmd 2: `no_bare_next_steps_header` | restored |
| C-NET | formatter supervised footer: `else if stderr_network_diagnostic(..).is_some()` -> `else if true` | XD cmd 2: `network_grant_help_only_with_network_evidence` | restored |
| C-NETa | `format_grant_help`: the `&& stderr_network_diagnostic(..)` term removed (first attempt) | XBC cmd 2: `network_grant_help_only_with_network_evidence` stayed GREEN: that branch is not reachable by the test (it prints help through the other branch). Recorded so the next reader does not repeat the mutation; C-NET is the effective one | restored |
| C-UB | `query_ext::is_over_broad_grant_target`: body -> `false` | XD cmd 2: `unresolved_binary_dir_hint_is_not_a_root_grant` (`is_over_broad_grant_target("/")`) | restored |
| C-UBs | formatter exit-127 call site: `is_over_broad_grant_target(parent) && false` | XBC cmd 2 (selector included `unresolved_binary_dir_hint_is_not_a_root_grant`): GREEN, because that test only calls the helper, never the call site. **SURVIVED**, gap test `exit_127_binary_directly_under_filesystem_root_grants_the_file` added (commit 83400e45) | restored |
| C-127 | same call-site edit as C-UBs, re-run after the gap test | XF (2 run, 1 red): `exit_127_binary_directly_under_filesystem_root_grants_the_file` (panic shows the footer, no `--read-file`) | restored |
| C47 | `evaluate_network_sockaddrs`: `if throttle.admit()` -> `if throttle.admit() \|\| true` | XBC cmd 2: `denial_audit_is_throttled_not_the_denial` (left 8, right 5: "only admitted denials recorded"). Single-mutation re-run XK (3 run, 2 red): `denial_audit_is_throttled_not_the_denial` (left 11, right 5) and `suppressed_summary_flushed_at_exit` (left 10, right 2); `allowed_network_call_never_denied_under_load` stays green, so it belongs to C48 | restored |
| C48 | same function: allowed sockaddr acquires the limiter and is denied when exhausted | XBC cmd 2: `allowed_network_call_never_denied_under_load` (left DenyEacces, right Continue) | restored |
| C-SUP | `flush_suppressed_network_denials`: `count` forced `0` | XBC cmd 2 showed `suppressed_summary_flushed_at_exit` red (left 6, right 2) but C47 was in the same batch and also explains it. Single-mutation run XJ (3 run, 1 red): only `suppressed_summary_flushed_at_exit` ("exactly one summary event", left 2, right 3); the other two stay green | restored |
| C49 | `add_patch_grant`: protected-root check `&& false` | XBC cmd 2: `protected_root_inside_is_refused`, `protected_root_contained_by_target_is_refused` (`matches!(outcome, RefusedProtected(_))`) | restored |
| C49b | `add_patch_grant`: protected-root check `\|\| true` (blanket refusal) | XD cmd 1: `protected_root_valid_denial_is_still_added` (left RefusedProtected, right Added) | restored |
| C-AP | `suggested_flag_parts_with`: the over-broad parent branch disabled (`&& false`) | XBC cmd 2: `add_patch_grant_missing_home_child_uses_exact_path` (panic "exact path grant"), `suggested_flag_home_child` (left "/home/nono-test-home") | restored |
| C50 | `query_path_with_caps` (CLI): `best_read` filtered to `None` | XBC cmd 2: `readwrite_union_names_both_grants` ("expected union allow, got Denied insufficient_access") | restored |
| C50core | core `QueryContext::query_path`: `best_read` filtered to `None` | XBC cmd 3 (core, 1 run, 1 red): `query_two_separate_grants_read_write_is_allowed` (Denied(InsufficientAccess granted "write")) | restored |
| C22d | `is_over_broad_parent`: guard never refuses (unix) | XH: `guard_filesystem_root_unix`, `suggested_flag_drive_root`, `suggested_flag_home_child`, `suggested_flag_users_parent`, `existing_target_sensitive_root_returns_none` | restored |
| C21u | `is_filesystem_root_path`: trailing `saw_root_part` -> `false` (the row 21 edit, on unix) | XD cmd 1: `guard_filesystem_root_unix` and `suggested_flag_drive_root` stayed GREEN: **SURVIVED, EQUIVALENT on unix**: `/` is an ancestor of every sensitive root, so the `covers_root` rule refuses it independently. Those two tests are proven by C22d instead | restored |

## Reconciliation

Every new test from plans 01-09 (taken from the added `#[test]` functions in `git diff 482904e9~1..HEAD -- crates`, plus the kept `windows_no_console_denies_gracefully` and the five gap tests added by this plan) is mapped to a perturbation row, with its basis. The removed test `existing_broad_cwd_grant_prints_narrow_message` is not listed.

| test | row | basis |
|---|---|---|
| `add_patch_grant_missing_home_child_uses_exact_path` | C-AP | container row C-AP |
| `affirmative_requires_explicit_yes` | 6 | row 6 |
| `allow_all_honours_allowed_domain_list` | 32 | row 32 |
| `allow_all_honours_denied_domains` | 32 | row 32 |
| `allow_domain_suggestion_omitted_for_unsafe` | N5 | row N5 |
| `allowed_network_call_never_denied_under_load` | C48 | container row C48 |
| `approval_pauses_relay` | C43 | container row C43 |
| `approval_without_relay_still_asks_backend` | C43b | container row C43b |
| `approvals_route_through_relay_wrapper` | C44a | container row C44a |
| `arm_failure_denies_without_reading` | 4 | row 4 |
| `backend_approval_calls_are_confined_to_the_dispatchers` | 44b-rerun | gap test (added in 125-10); row 44b-rerun |
| `broken_network_policy_is_an_error` | 30b | row 30b |
| `cap_denies_new_without_insert` | 10 | rows 10, 11, 10b |
| `confirm_empty_input_is_denied` | C38 | container row C38 |
| `confirm_read_failure_denies_by_error` | C38c | container row C38c |
| `confirm_typed_word_empty_input_is_denied` | C38b | container row C38b |
| `consent_prompts_route_through_helper` | 7r, 8r | rows 7r, 8r |
| `consent_reader_discards_early_input_and_accepts_fresh_response` | C36 | container row C36 |
| `consent_scan_names_offending_file` | V1 | row V1 |
| `cwd_prompt_skipped_when_stdin_piped` | 53, 53b | rows 53, 53b |
| `denial_audit_is_throttled_not_the_denial` | C47 | container row C47 |
| `deny_domain_host_port_then_bare` | 32b | row 32b |
| `deny_paths_omitted_when_empty` | S1r | row S1r |
| `deny_paths_round_trip` | S2 | row S2 |
| `dispatchers_use_shared_helper` | 12 | row 12 |
| `duplicate_denied` | 10b | row 10b |
| `event_order_is_pinned` | 1, 2, 5, 8c | rows 1, 2, 5, 8c |
| `existing_broad_grant_prints_narrow_message` | C45 | container row C45 |
| `existing_narrow_grant_still_upgrades` | C45e | container row C45e |
| `existing_target_sensitive_root_returns_none` | C45 | container row C45 |
| `exit_127_binary_directly_under_filesystem_root_grants_the_file` | C-127 | gap test; container row C-127 |
| `filesystem_deny_short_circuits_before_query_path` | 31 | row 31 |
| `flush_failure_denies` | 3 | row 3 (also red under row 1) |
| `from_caps_with_denies_records_paths` | S2 | row S2 |
| `full_multiline_prompt_is_one_write_after_flush` | 1, 8c | rows 1, 8c |
| `grant_help_requires_observed_path_evidence` | C46 | container row C46 |
| `grant_path_remediation_is_exact_denial_path` | 29 | row 29 (ALREADY SAFE perturbation, D-03) |
| `guard_appdata_roots` | 22b | rows 22b, 22c |
| `guard_case_insensitive_components` | 23 | row 23 |
| `guard_drive_root_refused_without_a_root_beneath_it` | 21-rerun | gap test; row 21-rerun |
| `guard_filesystem_root_unix` | C22d | container row C22d |
| `guard_home_parent_refused_by_home_root_alone` | 22-rerun | gap test; row 22-rerun |
| `guard_nested_project_dir_still_widens` | N1 | row N1 |
| `guard_protected_root_parent_and_child` | N4 | row N4 |
| `guard_unc_share_root` | N2 | rows N2, 21, 24, 24c |
| `guard_unresolved_roots_fail_closed_to_exact` | 25 | row 25 |
| `guard_verbatim_home_root_normalized_without_protected_roots` | 24b-rerun | gap test; rows 24b-rerun, 24b-rerun2, 24c-rerun |
| `guard_verbatim_prefix_normalized_both_sides` | N4b | row N4b (rows 24, 24b, 24c leave it green: protected-root overlap refuses the same paths) |
| `guarded_mode_forces_line_echo_processed_and_clears_raw_modes` | G1 | row G1 |
| `header_written_inside_session` | 51 | rows 51, 1, 2, 5, 8c |
| `is_filesystem_root_classifies` | 28 | row 28 |
| `known_network_profile_still_resolves` | 30c | row 30c |
| `launch_hint_non_root_suggests_read_not_allow` | 28b | row 28b |
| `launch_hint_root_parent_suggests_read_file` | 28 | row 28 |
| `matching_deny_path_exact_and_child` | 31 | row 31 |
| `matching_deny_path_sibling_not_matched` | 31b | row 31b |
| `mode_restored_on_error_and_panic` | 5 | row 5 (FakeConsole seam; production Drop is HUMAN-UAT #1) |
| `network_grant_help_only_with_network_evidence` | C-NET | container row C-NET |
| `no_bare_next_steps_header` | C-NB | container row C-NB |
| `open_url_request_ids_are_random` | C40 | container row C40 |
| `output_gate_holds_during_prompt_and_flushes_after` | 14 | row 14 |
| `output_gate_is_bounded_and_announces_drop` | 15 | rows 14, 15 |
| `output_gate_passes_through_when_inactive` | P1 | row P1 |
| `output_gate_starts_prompt_on_fresh_line` | 16 | row 16 |
| `overlap_includes_parent_of_protected_root` | 35c | row 35c |
| `overlap_normalizes_verbatim_both_sides` | 35, 35b | rows 35, 35b |
| `pause_drains_pending_output_before_leaving_relay` | C-B2 | container row C-B2 |
| `prompt_text_goes_whole_to_helper_and_is_not_printed_early` | 8b | row 8b |
| `prompts_do_not_interleave` | 17 | row 17 |
| `protected_root_contained_by_target_is_refused` | C49 | container row C49 |
| `protected_root_inside_is_refused` | C49 | container row C49 |
| `protected_root_valid_denial_is_still_added` | C49b | container row C49b |
| `pump_handshake_times_out_and_denies` | 18 | row 18 |
| `pump_parks_during_prompt` | 19 | row 19 |
| `query_most_specific_grant_wins` | 33 | row 33 |
| `query_network_unsafe_host_yields_no_suggestion` | N5 | row N5 |
| `query_single_cap_insufficient_stays_denied_on_windows` | 34c | row 34c |
| `query_two_separate_grants_read_write_is_allowed` | C50 | container row C50 (core) |
| `queued_yes_before_arm_is_discarded` | 1 | row 1 |
| `readwrite_union_names_both_grants` | C50 | container row C50 |
| `relay_ready_master_output_once_does_not_block_when_idle` | C42b | container row C42b |
| `relay_ready_master_output_once_forwards_pending_output` | C42a | container row C42a |
| `relay_ready_master_output_once_processes_one_chunk` | C-B4 | container rows C-B4, C42a |
| `replay_cache_cap_denies` | 10 | row 10 (windows dispatcher cap test) |
| `request_ids_unique_under_concurrency` | 13 | row 13 (ALREADY SAFE perturbation, D-03) |
| `resume_terminal_after_prompt_is_noop_without_terminal_client` | C-B3a | container row C-B3a |
| `resume_terminal_after_prompt_reports_resumed_with_terminal_client` | C41 | container row C41 |
| `review_skipped_when_stdin_piped` | 54, 54b | rows 54, 54b |
| `scan_covering_returns_best_and_sufficient` | 33 | row 33 |
| `session_drop_restores_console_before_releasing_held_output` | 52 | rows 52, 5, 14 |
| `shell_safe_hostname_accepts_strict_alphabet` | 26b | row 26b |
| `shell_safe_hostname_rejects_metacharacters` | 26 | row 26 |
| `start_logging_has_no_raw_console_write` | 20 | row 20 |
| `suggested_flag_drive_root` | 22d | row 22d (rows 21 and 22c leave it green: redundant refusal routes) |
| `suggested_flag_home_child` | 22d | row 22d, container row C-AP |
| `suggested_flag_users_parent` | 22d | row 22d |
| `suggestion_sites_are_guarded` | 27 | row 27 |
| `suppressed_summary_flushed_at_exit` | C-SUP | container row C-SUP |
| `text_prompt_discards_type_ahead_without_delay` | C36b | container row C36b |
| `union_rule_is_the_same_in_core_and_cli` | 34 | row 34 |
| `unique_request_id_unique_under_concurrency` | C39 | container row C39 (ALREADY SAFE perturbation, D-03) |
| `unknown_network_profile_is_an_error` | 30 | row 30 |
| `unresolved_binary_dir_hint_is_not_a_root_grant` | C-UB | container row C-UB (helper); call site: gap test below |
| `why_accepts_allow_and_deny_domain_flags` | CLI | row CLI |
| `windows_keeps_single_cap_sufficiency` | 34 | row 34 |
| `windows_no_console_denies_gracefully` | 9 | row 9 (pre-existing characterization kept by plan 01) |

Tests enumerated: 106. Tests mapped: 106.


## Final-tree gates (after all gap-test commits)

- Windows `cargo test -p nono-sandbox-cli --bin nono`: 2077 passed, 9 failed, 2 ignored. The 9 failures are exactly the baseline: `audit_session::tests::discover_sessions_does_not_warn_when_legacy_audit_root_is_empty`; `config::tests::` `nono_home_dir_falls_through_when_unset`, `nono_home_dir_rejects_non_absolute_override`, `nono_home_dir_returns_override_when_set`, `test_validated_home_falls_back_to_userprofile`, `test_validated_home_ignores_non_absolute_home_when_userprofile_exists`, `user_state_dir_uses_localappdata_on_windows`; `exec_strategy::labels_guard::tests::non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap`; `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`. The dynamic_tokens linked-worktree flake did not fire.
- `cargo test -p nono-sandbox --lib`: 963 passed, 0 failed.
- `cargo fmt --all -- --check`: clean. Host `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: clean.
- `cross clippy --workspace --all-targets --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: only the 3 accepted `tests/boundary_pointer_banner.rs` errors (`nono_bin`, `combined_output`, `POINTER_TEXT` never used).
- `cargo-zigbuild clippy --workspace --all-targets --target x86_64-apple-darwin` (SDKROOT unset): the same 3 errors only.
- `docker ps` afterwards: only the buildx buildkitd container; no orphaned test container (earlier orphans from the killed runs were inspected and killed). `git diff --quiet -- crates/` and `git status --porcelain crates/` clean.
