# Phase 121 - UPSEC-03: Uncovered-Window Disposition Table

Date: 2026-10-15. Scope: the 12 carve-out-touching upstream commits recorded in `116-DIVERGENCE-LEDGER.md` ("Uncovered-Window Finding") that fall between the two prior audit windows. This document describes the fork's present state only.

## Method

For each commit: `git show --stat <sha>` and `git show <sha>` to extract the identifiers the commit adds (types, fns, consts, fields, test names), then a fixed-string grep of the fork's `crates/` for EACH identifier. Status is derived from those per-identifier results (symbol presence), not from whether the touched files exist. The 121-RESEARCH table was treated as a hypothesis and re-checked; where this pass differs from earlier readings it is stated. Locations are by symbol; line numbers are indicative at the time of the check (HEAD 916fc8f6).

Status: PRESENT = the commit's symbols/behavior are in the fork; PARTIAL = infrastructure only; ABSENT = symbols not found.

## Table

| sha | PR | Symbols checked and result | Fork status | Disposition | Target phase / owner |
|-----|----|----------------------------|-------------|-------------|----------------------|
| `c5c7f56e` | #1538 | `AuditIngestEnvelope`, `AuditIngestReceipt`, `AuditSyncArgs`, `audit_client`, `platform_client`, `enroll`, `audit-delivery`: 0 hits each in `crates/`. `audit_client.rs` and `platform_client.rs` do not exist. | ABSENT | DEFER (operator decision) | Operator |
| `e9c17607` | #1497 | `proxy_with_custom_credential`, `host_allowlist_active`, `test_custom_credential_upstream_is_added_to_active_host_allowlist`, `test_custom_credential_preserves_open_network_policy`: 0 hits. Fork `build_proxy_config_from_flags` (proxy_runtime.rs) pushes endpoint-route upstreams into `plain_hosts` unconditionally; there is no `host_allowlist_active` gate. | ABSENT | NETH-05 (Phase 122) | Phase 122 |
| `ebdbe4c9` | #1428 | `RouteRateLimiter`, `mod rate_limit`, `rate_limit.rs`, `rate_limit_per`: 0 hits; `crates/nono-proxy/src/` has no `rate_limit.rs`. Other "RateLimit" hits are unrelated (`DenialReason::RateLimited` diagnostics). The commit also edits `tls_intercept/*`, which the fork does not have. | ABSENT | NETH-05 (Phase 122) | Phase 122 |
| `b3b048bf` | #1392 | `validate_proxy_conflicts`, `has_upstream_proxy`, `block_net_with_upstream_proxy_errors`, `shell_dry_run_rejects_block_net_with_upstream_proxy`, `run_launch_plan_rejects_block_net_with_upstream_proxy`, `profile_network_block_with_upstream_proxy_from_profile_errors`: 0 hits. Fork warns and ignores proxy config when `--block-net` wins (proxy_runtime.rs, `block_wins` path). | ABSENT | NETH-05 (Phase 122) | Phase 122 |
| `46bcfbb9` | #1127 | `parse_allow_endpoint_arg` (proxy_runtime.rs), `test_parse_allow_endpoint_arg_valid`, `..._path_must_start_with_slash`, `test_allow_endpoint_applied_to_credential_route`, `test_allow_endpoint_does_not_affect_other_routes`, `test_allow_endpoint_unknown_service_errors`, `test_allow_endpoint_no_credential_errors`, `endpoint_restrictions` (launch_runtime.rs, proxy_command.rs): all present. | PRESENT (earlier review said PARTIAL; overturned, every added fn and test found) | ALREADY PRESENT, no action | n/a |
| `cdeeb5b9` | #983 | PRESENT: `UpstreamPool`, `PinnedResolver`, `pin_host` (pool.rs; the fork signature takes `String`/`Vec`, upstream `&str`/`&[..]`), `enable_h2`, `allow_http2`, `tls_client_config`, `tls_config_key`. ABSENT: `pool_forward`, `inject_credential_structured`, `transform_path_for_credential`, `auth_mechanism_for_inject_mode`; no `forward.rs`; no `tls_intercept` module (cli.rs documents it as confirmed absent, not ported). | PARTIAL (pool infrastructure only; PARTIAL confirmed) | PROPOSED SKIP (fork-preserve), awaiting operator confirmation | Operator |
| `72bcfd66` | #1225 | `enum NetworkIntent` (launch_runtime.rs), `is_proxy_active`, `proxy_options`, `test_build_proxy_config_propagates_strict_filter`: present. `test_build_proxy_config_strict_filter_off_by_default` is absent by that name; the fork has the renamed `test_build_proxy_config_strict_filter_off_when_no_block` covering the same behavior. | PRESENT | ALREADY PRESENT, no action | n/a |
| `08ca19a8` | #1243 | `host_port_matches` (route.rs), `extract_host_port`, `test_extract_host_port_preserves_wildcard_host`, `test_host_port_matches_wildcard_subdomain_only`: present. `test_requires_intercept_wildcard_credential_upstream`: absent by name (it targets `requires_intercept`, a fork-divergent area; route.rs carries a comment noting tests for it were adapted). | PRESENT (matching logic and tests; one intercept-specific test not carried) | ALREADY PRESENT, no action | n/a |
| `5b8e94da` | #1207 | `V9FS_MAGIC`, `fs_type_unsupported`, `unsupported_filesystem_dev`, `test_fs_type_unsupported_v9fs_magic`, `test_unsupported_filesystem_dev_native_paths` all in `crates/nono/src/sandbox/linux.rs`. | PRESENT (Linux) | ALREADY PRESENT, no action | n/a |
| `9ce74e92` | #1210 | `recv_raw_fd_number` (supervisor/socket.rs), `acquire_fd_from_child` and the `pidfd_getfd` handshake (exec_strategy.rs), `test_build_seccomp_af_unix_filter_notifies_all_syscalls` (linux.rs), AfUnixOnly non-AF_UNIX pass-through placed before `rate_limiter.try_acquire()` (exec_strategy/supervisor_linux.rs), integration tests `af_unix_mediation_pathname_blocks_connect_to_unlisted_socket`, `..._allows_connect_to_listed_socket`, `filesystem_deny_blocks_unix_socket_connect_on_macos` (tests/socket_access_run.rs): all present. | PRESENT (earlier review said PARTIAL / different mechanism; overturned, the same mechanism is in the fork) | ALREADY PRESENT, no action | n/a |
| `062344a9` | #1525 | `load_capability_decisions`, `print_capability_decision`: 0 hits. Fork-native analog: `read_capability_decisions_from_ledger` (audit_commands.rs) and `AuditEventPayload::CapabilityDecision` (nono audit.rs). | ABSENT by name; fork-native analog exists | SKIP on Windows (Linux-only seccomp decisions) | n/a |
| `46db3ffb` | #1254 | `request_approval_with_relay_paused`, `SeccompNotificationState`: 0 hits. `resume_terminal_after_prompt` appears only as a doc-comment link in pty_proxy.rs; no definition exists. Fork has `pause_terminal_for_prompt` (pty_proxy.rs, used in startup_prompt.rs). | ABSENT (partial pause helper only) | APPR-03 (Phase 125) | Phase 125 |

Net: 5 PRESENT (#1127, #1225, #1243, #1207, #1210), 1 PARTIAL (#983), 6 ABSENT (#1538, #1497, #1428, #1392, #1525 by name, #1254).

## PARTIAL / re-checked rows

- #1127: overturned from PARTIAL to PRESENT. All added functions and tests found in the fork.
- #1210: overturned from PARTIAL to PRESENT. The pidfd handshake, raw-fd receive, and pass-through-before-rate-limiter ordering are all present.
- #983: PARTIAL confirmed. Only the pool/pinned-resolver infrastructure and the `allow_http2` / `enable_h2` plumbing exist; the forwarding and credential-structuring functions and the whole intercept layer are absent. The SKIP is PROPOSED (fork-preserve: the fork has no `tls_intercept` by prior lock), not decided; awaiting operator confirmation.

## Residual notes

- #1210: `crates/nono-cli/tests/socket_access_run.rs` exists and its test names match, but its bodies were not diffed against upstream. Linux/macOS-only.
- #1254 (APPR-03 owner): `pty_proxy.rs` `pause_terminal_for_prompt` has a doc comment linking `resume_terminal_after_prompt`, which is not defined in the fork. The link is dangling; Phase 125 should define the function or fix the doc.
- #1497 / #1392 (Phase 122): in `proxy_runtime.rs`, the endpoint-route upstream push into `plain_hosts` and the `--block-net` warn-and-ignore path are the two sites Phase 122 will touch; the ordering comments around `plain_hosts` assembly and `validate_expanded_proxy_no_proxy_conflicts` should be re-read first.
- #1243: the intercept-specific test `test_requires_intercept_wildcard_credential_upstream` was not carried; revisit only if an intercept layer is ever adopted.
