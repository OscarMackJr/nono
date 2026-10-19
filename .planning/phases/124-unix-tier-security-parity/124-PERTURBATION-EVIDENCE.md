# Phase 124 Perturbation Evidence

Plan 124-07 creates this file (UNIXP-01, UNIXP-02, UNIXP-03). Task 1 wrote the host sections, Task 2 appended the container section.

## Protocol

- Preflight: `git diff --quiet -- crates/` was true before every row (the runner aborts on a dirty tree).
- One scratch edit in one file per row, located by symbol (applied with `sed -i`, LF files), then the named selector run, red names captured with the `running N tests` count, then `git checkout -- <that file>`, then `git diff --quiet -- crates/` re-checked. Every row below ends "restored". No perturbation was committed.
- A row counts only when the mutated build compiled and the named test failed on an assertion (the panic text is quoted where it carries information). Rows that turned 0 tests red are recorded SURVIVED with the reason; none was tweaked until it died. A SURVIVED row whose claim the plans rely on got a gap test, committed separately, and the mutation was then re-applied and shown red ("-rerun" rows).
- Package names: `nono-sandbox` (lib) and `nono-sandbox-cli` (bin `nono`, no lib target). Selectors: `cargo test -p nono-sandbox --lib <filter>` ("lib") and `cargo test -p nono-sandbox-cli --bin nono <filter>` ("bin"). Every selector below ran N >= 1 tests.
- Host: Windows for every row in the UNIXP-01 / UNIXP-02 / UNIXP-03 (host) sections. `cfg(unix)`, Linux-only and macOS-only tests were NOT executed in these sections. The container section is labelled separately.
- Test counts: `policy::tests::` 139 before the gap tests, 140 after (the CLI half of the keychain gap test); `dynamic_tokens::tests::` 56 before the gap tests, 57 after the GIT_ prefix gap test, 58 after the relative-entry gap test; lib `sandbox::seatbelt_rules::` 13 before, 14 after.
- No test name in this file carries an advisory-id prefix.
- Baseline: the 9 pre-existing Windows `--bin nono` failures are outside every selector used here; none appears in any row.

## Suite gaps found and closed

| Row | Mutation that survived | Gap test (commit) |
|---|---|---|
| 17a | blanket `GIT_` prefix scrub in `git_command` removed (only) | `dynamic_tokens::tests::git_spawn_scrubs_unlisted_git_variables` (49ab9876). The existing test only set variables that are also in the explicit list |
| 18 / 18c | relative-entry filter removed | `dynamic_tokens::tests::git_spawn_refuses_relative_entry_that_reaches_a_git_binary` (70fccb97). The existing test used directories with no `git` in them, so it failed closed with the filters removed. Rows 18 and 18c stay SURVIVED (equivalent: `resolve_git_binary` has three independent layers); row 18d removes all three and the new test dies |
| 20d | string `starts_with` in the keychain directory-cover branch (lib and CLI predicate) | `keychain_predicate_string_prefix_directory_is_not_an_ancestor` (lib) and `keychain_exception_string_prefix_directory_is_not_an_ancestor` (CLI), commit b0db06e0. The shared table only held a sibling whose text is not a prefix of the DB path |

## UNIXP-01 (host: Windows)

Sources: `crates/nono-cli/src/policy.rs`, `protected_paths.rs`, `proxy_runtime.rs`, `capability_ext.rs`, `crates/nono/src/sandbox/seatbelt_rules.rs`, `macos.rs`. The `bin` selector is `policy::tests::` (139 tests) unless a row says otherwise.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `emit_macos_deny_rules_for_path`: non-leaf network filter `subpath` -> `path` (leaf `path` kept) | bin 139 run, 3 red: policy::tests::emit_macos_deny_directory_uses_subpath_network_rule, emit_macos_deny_missing_target_uses_subpath_network_rule, deny_leaf_rule_mirrors | restored |
| 2 | `emit_macos_deny_rules_for_path`: leaf network filter `path` -> `subpath` | bin 139 run, 2 red: policy::tests::emit_macos_deny_regular_file_uses_path_network_rule, deny_leaf_rule_mirrors | restored |
| 3a | `is_deny_leaf`: `exists && !is_dir` -> `exists && is_file` | bin 139 run, 0 red: SURVIVED on Windows by construction (the two predicates differ only for a socket node, which cannot be created on this host). Rerun under the container: see row 3a-cross in the container section | restored |
| 3b | `is_deny_leaf`: body -> `false` | bin 139 run, 2 red: policy::tests::emit_macos_deny_regular_file_uses_path_network_rule, deny_leaf_rule_mirrors (`is_deny_leaf("...leaf.txt")`, left: false) | restored |
| 4 | `apply_deny_overrides`: `is_deny_leaf(op)` -> `op.is_file()` | bin 139 run, 1 red: policy::tests::deny_leaf_rule_mirrors ("fn apply_deny_overrides must use is_deny_leaf, not is_file()") | restored |
| 5 | `protected_paths::emit_deny_rules_for_path`: delegation replaced by a subpath file-deny body with no network rule | bin `protected_paths::` 7 run, 1 red: protected_paths::tests::deny_rules_for_directory_include_recursive_network_deny ("should allow metadata") | restored |
| 6 | `is_network_platform_rule`: always false (`strip_prefix('(').filter(\|_\| false)`) | lib `sandbox::seatbelt_rules::` 13 run, 2 red: is_network_platform_rule_classifies ("assertion failed: is_network_platform_rule(...)"), partition_preserves_relative_order_within_each_class. (A "6b" run of the bin policy tests against this lib edit was meaningless, because `is_network_platform_rule` is `pub(crate)` to the lib; it stayed green and is not counted) | restored |
| 7 | `macos.rs`: text of the `SEATBELT-ORDER: network section` and `network platform rules` markers swapped | lib 13 run, 1 red: generate_profile_marker_order_is_pinned ("marker out of order: // SEATBELT-ORDER: network platform rules") | restored |
| 8 | `regex_escape_path_for_seatbelt` (lib): double-quote arm deleted | lib 13 run, 2 red: escaper_corpus_never_emits_unescaped_quote, escaper_corpus_quote_breakout_is_closed | restored |
| 8b | `policy::escape_seatbelt_regex_path`: double-quote arm deleted | bin 139 run, 3 red: escape_seatbelt_regex_corpus ("unescaped quote in ..."), atomic_temp_write_rule_escapes_quote_and_rejects_control, atomic_temp_unlink_rule_covers_temp_names | restored |
| 8c | `capability_ext.rs`: private `fn regex_escape_path(_p: &str) {}` appended | bin 139 run, 1 red: policy::tests::capability_ext_has_no_private_regex_escaper ("capability_ext.rs must use policy::escape_seatbelt_regex_path (D-23)") | restored |
| 9 | `socket_bypass_intersection`: `is_user_intent` filter replaced by `true` | bin 139 run, 1 red: socket_bypass_intersection_excludes_group_sourced_grant (left: 2, right: 1) | restored |
| 9b | `emit_macos_socket_bypass_rules`: `permits_bind()` replaced by `true` | bin 139 run, 1 red: socket_bypass_intersection_bind_rule_only_for_connect_bind ("Connect scope must not gain bind") | restored |
| 10 | `proxy_runtime::spiffe_socket_deny_rule`: `(path` -> `(subpath` | bin `proxy_runtime::tests::spiffe` 1 run, 1 red: spiffe_deny_is_exact_path (left `(subpath ...)`, right `(path ...)`) | restored |

Not host-perturbable (macOS only, compile-only, D-06): `test_generate_profile_socket_deny_and_bypass_follow_socket_grant`, `test_generate_profile_non_network_platform_rule_stays_before_network_section`, `test_apply_deny_overrides_reopens_explicit_unix_socket`, the migrated `test_regex_escape_path_*`, and the two `socket_access_run` macOS integration tests. These carry no perturbation and are NOT proven; they are HUMAN-UAT items.

## UNIXP-02 (host: Windows)

Sources: `crates/nono-cli/src/dynamic_tokens.rs`. Selector bin `dynamic_tokens::tests::`: 56 tests before the gap tests, 57 after the first, 58 after the second.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 11 | `parse_paths_with_drops`: the `continue` after the drop deleted | 56 run, 6 red: drops_values_from_agent_writable_origin ("hooksPath kept: [\"/h/hooks\"]"), deny_list_keeps_value_and_warns, unresolvable_origin_is_dropped, token_derived_write_grant_hides_origin, writable_origin_does_not_follow_include_targets, grant_list_omits_value_and_warns | restored |
| 12 | `origin_is_agent_writable`: `Undetermined(_)` mapped to not-writable | 56 run, 2 red: unresolvable_origin_is_dropped ("missing origin kept hooksPath"), write_scope_agrees_with_hook_integrity (disagreement for `...\missing`, left: false right: true) | restored |
| 13 | `origin_is_agent_writable`: replaced by a lexical `starts_with(root)` | 56 run, 8 red (runner output capped at 30 lines; the 8 named are those that were printed): drops_values_from_agent_writable_origin, git_spawn_skips_agent_writable_path_dir, token_derived_write_grant_hides_origin, unresolvable_origin_is_dropped, writable_origin_does_not_follow_include_targets, write_scope_agrees_with_hook_integrity (disagreement for `...\inside`), write_scope_check_has_a_single_predicate_in_production_text, grant_list_omits_value_and_warns | restored |
| 14 | `resolve_write_scope_with`: loop `0..MAX_SCOPE_PASSES` -> `0..1` | 56 run, 4 red: fixed_point_cap_fails_closed ("must stop at the cap", left 1 right 4), fixed_point_follows_chain_and_stops, token_derived_write_grant_hides_origin, snapshot_is_order_independent | restored |
| 14b | `resolve_write_scope_with`: only the first token list consulted | 56 run, 1 red: snapshot_is_order_independent (`...\b` missing) | restored |
| 14c | `resolve_write_scope_with`: the cap `Err` replaced by `Ok(scope)` | 56 run, 1 red: fixed_point_cap_fails_closed ("a chain that never settles must fail closed") | restored |
| 15 | `expand_dynamic_tokens`: `if kind == TokenListKind::Deny` -> `if false` (Deny handled as Grant) | 56 run, 1 red: deny_list_keeps_value_and_warns ("deny list lost a deny", left [] right ["/h/hooks"]) | restored |
| 16 | `git::run`: a second bare `Command::new("git")` added | 56 run, 1 red: git_spawn_has_single_construction_site (left 2, right 1) | restored |
| 17a | `git_command`: blanket `GIT_` prefix `env_remove` replaced by a no-op | 56 run, 0 red: SURVIVED = SUITE GAP (see gap table). With the gap test in place: row 17a-rerun, 57 run, 1 red: git_spawn_scrubs_unlisted_git_variables ("GIT_SSH_COMMAND (not in the explicit list) must be removed by the GIT_ prefix scrub") | restored |
| 17b | `git_command`: `SCRUBBED_GIT_VARS` `env_remove` replaced by a no-op (only) | 56 run, 0 red: SURVIVED, EQUIVALENT. Every name in the explicit list begins `GIT_`, so the blanket loop removes the same variables; the list is a belt-and-braces / documentation layer | restored |
| 17c | `git_command`: both scrub loops no-ops | 56 run, 1 red: git_spawn_scrubs_git_environment ("GIT_DIR must be removed from the spawned git's environment") | restored |
| 18 | `resolve_git_binary`: `entry.is_absolute()` filter removed (only) | 56 run, 0 red: SURVIVED, EQUIVALENT. The writability filter treats a relative entry as `Undetermined` (= writable) and drops it, and the final `resolved.is_absolute()` check backstops a third time | restored |
| 18b | `resolve_git_binary`: writability filter removed (only) | 56 run, 1 red: git_spawn_skips_agent_writable_path_dir | restored |
| 18c | `resolve_git_binary`: absolute filter AND writability filter removed | 57 run, 1 red: git_spawn_skips_agent_writable_path_dir. The relative test stayed green (probe: result was `Err("resolved git path '..\\..\\...\\relgit\\git.exe' is not absolute")`, i.e. the third layer caught it) | restored |
| 18d | `resolve_git_binary`: all three layers removed (both filters and the `resolved.is_absolute()` check) | 7 run (`git_spawn` filter), 2 red: git_spawn_refuses_relative_entry_that_reaches_a_git_binary ("a relative entry reaching a git binary must not be used: Ok(\"..\\\\..\\\\...\\\\relgit\\\\git.exe\")"), git_spawn_skips_agent_writable_path_dir | restored |
| 19 | `validate_git_redirect`: `if true { return Ok(()); }` at the top | 56 run, 4 red: post_resolution_check_rejects_forged_worktrees_entry_without_backlink, post_resolution_check_rejects_gitdir_pointer_outside_workdir, post_resolution_check_rejects_toplevel_outside_workdir_ancestry, real_git_planted_gitdir_pointer_is_dropped ("planted pointer reached the grant") | restored |
| 19b | `validate_git_redirect`: `backlink == dot_git` -> `false` | 56 run, 4 red: post_resolution_check_accepts_linked_worktree_with_backlink, git_read_common_dir_returns_absolute_path_in_worktree, git_read_main_worktree_returns_main_repo_root_in_linked_worktree, real_git_linked_worktree_is_kept ("legitimate worktree dropped") | restored |
| 19c | `validate_git_redirect`: `return Ok(())` as the first statement of the `worktrees/*` loop | 56 run, 1 red: post_resolution_check_rejects_forged_worktrees_entry_without_backlink ("a worktrees/* entry without a backlink must not count") | restored |

## UNIXP-03 (host: Windows)

Sources: `crates/nono/src/sandbox/seatbelt_rules.rs`, `crates/nono-cli/src/policy.rs`, `capability_ext.rs`.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 20 | lib `fs_cap_counts_as_explicit_keychain_access`: `!is_user_intent()` -> `false` | lib `sandbox::seatbelt_rules::tests::keychain` 4 run, 2 red: keychain_predicate_table_matches_expectations ("case: group exact file"), keychain_predicate_group_source_never_counts | restored |
| 20b | CLI `keychain_exception_cap_matches`: same edit | bin `policy::tests::keychain` 2 run, 2 red: keychain_exception_predicate_agrees_with_lib ("case: group exact file"), keychain_sites_reference_is_user_intent ("CLI predicate must gate on is_user_intent") | restored |
| 20c | lib predicate: directory-cover branch -> `false` | lib 4 run, 2 red: keychain_predicate_directory_cover_counts_by_component, keychain_predicate_table_matches_expectations ("case: user directory ancestor") | restored |
| 20c-cli | CLI predicate: directory-cover branch -> `false` | bin 2 run, 1 red: keychain_exception_predicate_agrees_with_lib ("case: user directory ancestor") | restored |
| 20d | lib predicate: component `starts_with` -> string `starts_with` | lib 4 run, 0 red: SURVIVED = SUITE GAP (see gap table) | restored |
| 20d-cli | CLI predicate: same edit | bin 2 run, 0 red: SURVIVED = SUITE GAP | restored |
| 20d-rerun | lib predicate, string `starts_with`, with the gap test | lib 5 run, 1 red: keychain_predicate_string_prefix_directory_is_not_an_ancestor ("assertion failed: !fs_cap_counts_as_explicit_keychain_access(&cap, db)") | restored |
| 20d-cli-rerun | CLI predicate, string `starts_with`, with the gap test | bin 3 run, 1 red: keychain_exception_string_prefix_directory_is_not_an_ancestor ("assertion failed: !keychain_exception_cap_matches(&cap, db)") | restored |
| 21 | `atomic_temp_write_rule`: `[0-9a-f]` -> `[0-9]` | bin `policy::tests::atomic_temp` 3 run, 1 red: atomic_temp_write_rule_matches_hex_suffix | restored |
| 21b | `atomic_temp_write_rule`: `file-read-metadata` removed | bin 3 run, 1 red: atomic_temp_write_rule_matches_hex_suffix | restored |
| 21c | `atomic_temp_unlink_rule`: returns the empty string | bin 3 run, 1 red: atomic_temp_unlink_rule_covers_temp_names | restored |
| 22 | `capability_ext.rs`: one CLI `add_atomic_write_rule(caps, &cap)?` call (line 1380) removed. The file has 6 call sites outside the two definitions, not 4 as the plan said | bin `capability_ext::tests::atomic_write_rule_sites` 1 run, 1 red: atomic_write_rule_sites_are_all_wired ("expected >= 6 call sites, found 5") | restored |

Rows 21 and 21b were first run against the wrong line (sed no-op, aborted by the runner) and re-run against the right line; the table shows the real runs. Note for 22: the test is a count of call-site text, not a behavioural test; the behavioural check (`cli_file_grant_sites_register_atomic_write_rule`) is macOS-only and compile-only here.

Final restored-tree host runs (after the last restore): `dynamic_tokens::tests::` 58 passed / 0 failed; `policy::tests::` 140 passed / 0 failed; lib `sandbox::seatbelt_rules::` 14 passed / 0 failed.

## UNIXP-03 (runs under cross)

Host: Windows driving `cross test ... --target x86_64-unknown-linux-gnu` (Docker container, linux-gnu, git 2.39.5 inside, no python). Every row is a scratch `sed` edit of one file, rebuilt in the container (6 to 9 minutes per lib row, 18 to 30 minutes per bin row), run, then `git checkout -- <file>`. The lib selector is `cross test -p nono-sandbox --lib --target x86_64-unknown-linux-gnu -- arch_guard seccomp_syscall_only tcp_only_baseline static_network_baseline` (11 tests). The bin selector is `cross test -p nono-sandbox-cli --bin nono --target x86_64-unknown-linux-gnu -- proxy_only proxy_port_lists proxy_fallback dynamic_token emit_macos_deny_unix_socket_leaf deny_leaf_rule_mirrors` (80 tests, 81 after the symlink gap test). Source for rows 23 to 28b: `crates/nono/src/sandbox/linux.rs`.

Seccomp arch-guard rows (lib, 11 run each). In every 23x row the mismatch action of exactly one builder was changed at its `prepend_seccomp_arch_guard(_vec)` call, and the table test names exactly that builder:

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 23a | `build_seccomp_openat_notify_filter`: mismatch ALLOW -> ERRNO(EPERM) | 2 red: arch_guard_table_covers_every_builder ("build_seccomp_openat_notify_filter: i386 socketcall must get the table mismatch action", left 327681 right 2147418112), arch_guard_x32_bit_gets_mismatch_action | restored |
| 23b | `build_seccomp_block_network_filter`: mismatch -> ALLOW | 2 red: arch_guard_table_covers_every_builder ("build_seccomp_block_network_filter: ..."), arch_guard_x32_bit_gets_mismatch_action | restored |
| 23c | `build_seccomp_tcp_only_network_filter`: mismatch -> ALLOW | 2 red: arch_guard_table_covers_every_builder ("build_seccomp_tcp_only_network_filter: ..."), arch_guard_x32_bit_gets_mismatch_action | restored |
| 23d | `build_seccomp_proxy_filter`: mismatch -> ALLOW | 2 red: arch_guard_table_covers_every_builder ("build_seccomp_proxy_filter: ..."), arch_guard_x32_bit_gets_mismatch_action | restored |
| 23e | `build_seccomp_af_unix_filter`: mismatch EACCES -> ALLOW | 2 red: arch_guard_table_covers_every_builder ("build_seccomp_af_unix_filter: ..."), arch_guard_x32_bit_gets_mismatch_action | restored |
| 23f | `build_seccomp_af_unix_nogrant_filter`: mismatch EPERM -> ALLOW | 2 red: arch_guard_table_covers_every_builder ("build_seccomp_af_unix_nogrant_filter: ..."), arch_guard_x32_bit_gets_mismatch_action | restored |
| 24 | `build_seccomp_proxy_filter`: mismatch EACCES -> EPERM | 2 red: arch_guard_table_covers_every_builder, arch_guard_x32_bit_gets_mismatch_action (left 327681 right 327693) | restored |
| 25 | `X32_SYSCALL_BIT` 0x4000_0000 -> 0x2000_0000 | 1 red: arch_guard_aarch64_constants_are_pinned (left 536870912 right 1073741824). NOT arch_guard_x32_bit_gets_mismatch_action as the plan expected: that test and the builders both read the constant, so only the independent pin test can see the change. The pin test is the oracle by design | restored |
| 26 | `NATIVE_AUDIT_ARCH` 0xc000_003e -> 0xc000_003f | 1 red: arch_guard_aarch64_constants_are_pinned (left 3221225535 right 3221225534). NOT arch_guard_native_syscalls_unchanged as the plan expected, for the same circularity reason | restored |
| 26b | stray `libc::SYS_seccomp` reference added in `build_seccomp_af_unix_nogrant_filter` | 1 red: seccomp_syscall_only_inside_set_mode_filter ("exactly one SYS_seccomp call site (inside set_mode_filter) is allowed, found 2"). The signature-change variant was not run | restored |
| 27 | unlisted `fn build_seccomp_probe_test() {}` added in production text | 1 red: arch_guard_builder_table_is_complete ("build_seccomp_probe_test is a seccomp filter builder missing from the arch-guard table") | restored |
| 28 | `build_seccomp_tcp_only_network_filter`: `SOCK_STREAM` comparand -> `SOCK_DGRAM` | 3 red: tcp_only_baseline_denies_udp_and_raw ("socket[2, 2, 0, 0, 0, 0] must be denied with EPERM"), tcp_only_baseline_allows_tcp_streams_and_unix ("socket[2, 1, 0, 0, 0, 0] must be allowed"), arch_guard_native_syscalls_unchanged | restored |
| 28b | `static_network_baseline_filter`: ProxyOnly arm -> `None` | 1 red: static_network_baseline_selection (left None right Some(TcpOnly)) | restored |

Bin rows (80 tests each unless stated; real git runs inside the container):

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 3a-cross | `policy::is_deny_leaf`: `exists && !is_dir` -> `exists && is_file` (the row that survived on Windows) | 80 run, 1 red: policy::tests::emit_macos_deny_unix_socket_leaf_uses_path_network_rule ("a socket node is a leaf") | restored |
| 29 | `decide_network_notification`: `is_loopback &&` conjunct removed from the connect arm | 80 run, 1 red: exec_strategy::supervisor_linux::tests::network_decision::proxy_only_denies_external_destination_for_open_port ("external port 5432", left Allow right Deny) | restored |
| 30 | `decide_network_notification`: range check removed | 80 run, 1 red: ...::proxy_only_allows_explicit_localhost_connect_range ("port 3000", left Deny right Allow) | restored |
| 30b | `decide_network_notification`: discrete `proxy_connect_ports.contains(&port)` check removed | 80 run, 1 red: ...::proxy_only_allows_explicit_localhost_connect_port ("syscall 42", left Deny right Allow) | restored |
| 31 | `proxy_port_lists`: discrete localhost ports no longer unioned into the bind ports (`for &p in [].iter()`) | 80 run, 1 red: supervised_runtime::tests::proxy_port_lists_extend_bind_with_discrete_localhost_ports (left [3000, 5432] right [3000, 5432, 6379]) | restored |
| 31b | `proxy_port_lists`: connect ports and ranges left empty | 80 run, 1 red: supervised_runtime::tests::proxy_port_lists_fill_connect_fields (left [] right [5432]) | restored |
| 32 | `seccomp_proxy_fallback_required` -> `false` | 80 run, 1 red: execution_runtime::tests::proxy_fallback_required_for_proxy_only_on_native_linux ("assertion failed: super::seccomp_proxy_fallback_required(true, false)") | restored |
| 32b | `seccomp_proxy_fallback_required` -> `needs_proxy` (ignores `is_wsl2`) | 80 run, 1 red: execution_runtime::tests::proxy_fallback_not_required_on_wsl2 ("assertion failed: !super::seccomp_proxy_fallback_required(true, true)") | restored |
| 33 | write-scope builder in `capability_ext.rs`: `resolve_write_scope` given only the first token list (`&token_write_lists[..1]`) | 80 run, 1 red: capability_ext::tests::dynamic_token_toplevel_parent_in_write_list_hides_config_origin. The plan's prescribed target `dynamic_token_snapshot_independent_of_list_order` stayed GREEN under this variant, and the prescribed edit (empty `HookWriteScope` for the write list) was not run. The same property is killed at the unit level on the host by row 14b (`snapshot_is_order_independent`). Recorded as an open residual below | restored |
| 34 | `capability_ext`: `add_deny_access` list expanded with `TokenListKind::Grant` | 80 run, 1 red: capability_ext::tests::dynamic_token_deny_list_keeps_dropped_value ("a value dropped from a grant list must still be denied") | restored |
| 34b | `capability_ext`: `bypass_protection` list expanded with `TokenListKind::Deny` | 80 run, 1 red: capability_ext::tests::dynamic_token_bypass_list_drops_value ("a dropped bypass value must not be applied") | restored |
| 35 | `origin_is_agent_writable`: canonicalize the origin first, then a lexical compare against the roots | 80 run, 1 red: write_scope_check_has_a_single_predicate_in_production_text (the mutation removes the `pin_requirement` call). `symlink_origin_hop_is_writable` stayed GREEN: it only covers a link outside the root pointing in, which canonicalize-first also catches. SUITE GAP (see gap note below) | restored |
| 35-rerun | same mutation, with the reverse-direction gap test | 81 run, 2 red: symlink_inside_writable_root_pointing_outside_is_writable ("a link inside the writable root kept values"), write_scope_check_has_a_single_predicate_in_production_text | restored |
| 35b | `origin_is_agent_writable`: lexical `starts_with(root)` only (the row 13 edit, now on Unix) | 81 run, 4 red: symlink_origin_hop_is_writable, unresolvable_origin_is_dropped, write_scope_agrees_with_hook_integrity, write_scope_check_has_a_single_predicate_in_production_text | restored |

Gap added by this section: rows 35 / 35-rerun, gap test `dynamic_tokens::tests::symlink_inside_writable_root_pointing_outside_is_writable` (commit 8cdc9b7a, `cfg(unix)`, so it ran only in the container).

### macOS-only rows: compile-only, no perturbation (D-06)

Each of these is NOT proven by this plan and is a HUMAN-UAT item. None can run on Windows or in the linux container.

- `test_generate_profile_socket_deny_and_bypass_follow_socket_grant` and `test_generate_profile_non_network_platform_rule_stays_before_network_section` (macos.rs): exercise the real `generate_profile`, which is `cfg(target_os = "macos")`. The host-runnable half (marker order, classifier, partition) is perturbed by rows 6 and 7.
- `filesystem_directory_deny_blocks_nested_unix_socket_connect_on_macos` and `filesystem_deny_bypass_reallows_granted_control_socket_on_macos` (tests/socket_access_run.rs): need a real Seatbelt sandbox and python3.
- `test_apply_deny_overrides_reopens_explicit_unix_socket` (policy.rs) and `cli_file_grant_sites_register_atomic_write_rule` (capability_ext.rs): macOS-gated; the call-site count is perturbed by row 22.
- The macOS keychain unit test and the migrated `test_regex_escape_path_*`: macOS-gated; the predicate and the escaper themselves are perturbed by rows 8 and 20.

### Self-skipping tests (listed apart, never counted as red or green)

The three fork-based tests that install the real proxy filter (`install_seccomp_proxy_filter(false)`) write a sentinel and report success when the seccomp install is refused, so a skip is indistinguishable from a pass in libtest output (recorded by plan 02). None was used as a perturbation target and none appears in any "Red tests" cell.

### Final restored-tree runs (container, N >= 1, all green)

| Selector | Result |
|---|---|
| lib `arch_guard` | running 5 tests, 5 passed / 0 failed |
| lib `seccomp_syscall_only` | running 1 test, 1 passed / 0 failed |
| lib `tcp_only_baseline` | running 4 tests, 4 passed / 0 failed |
| lib `static_network_baseline` | running 1 test, 1 passed / 0 failed |
| bin `proxy_only` | running 8 tests, 8 passed / 0 failed |
| bin `proxy_port_lists` | running 2 tests, 2 passed / 0 failed |
| bin `proxy_fallback` | running 4 tests, 4 passed / 0 failed |
| bin `dynamic_token` | running 67 tests, 67 passed / 0 failed (includes the host gap tests and the unix symlink gap test) |
| bin `symlink` | running 25 tests, 25 passed / 0 failed |
| bin `emit_macos_deny_unix_socket_leaf` | running 1 test, 1 passed / 0 failed |
| bin `deny_leaf_rule_mirrors` | running 1 test, 1 passed / 0 failed |

## Open residuals

- `capability_ext::tests::dynamic_token_snapshot_independent_of_list_order`, `dynamic_token_hooks_path_dropped_when_origin_writable` and `dynamic_token_hooks_path_kept_when_origin_not_writable` were not killed by any container row (row 33 as run killed a different test; the other two had no row in the plan). The same properties are killed at the unit level by host rows 11 to 14b. A dedicated capability_ext-level mutation (empty `HookWriteScope` for the write list; hooks_path origin check bypassed) remains to be run if the capability_ext-level claim is relied on.
- The signature-change variant of row 26b (`set_mode_filter` parameter type) was not run; the stray-call variant was.
- Rows 25 and 26 are killed only by the independent pin test `arch_guard_aarch64_constants_are_pinned`. If that test is deleted or made to read the constants, the x32 and arch checks become unobserved.
- All macOS-only behaviour is unproven (see above).
