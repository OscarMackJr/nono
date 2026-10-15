# UPST13 Feature Review: upstream nono v0.69.0..v0.80.0 against the Windows fork

Quick task 261014-jtz. Analysis only. Date 2026-10-14. Requirement context: FUT-08 (UPST13).
Fork tree: crate version 0.70.0, absorbed through upstream v0.69.0 (UPST12, phases 108-114).
Upstream range reviewed: `git log v0.69.0..v0.80.0` = 293 non-merge commits (plus 1 merge), 12 tags.

## Method and rules applied

- READ-ONLY. No source, ROADMAP.md, REQUIREMENTS.md, PROJECT.md, or STATE.md edits. No `gh` writes, no push.
  Only `git log/show/diff`, `grep`, and file reads were used.
- Operator premise: the fork can never merge to upstream main. Everything below is selective incorporation
  plus alignment, never merge planning.
- Fork presence is SYMBOL-level (Lesson a). Two evidence grades are marked on every ledger row:
  - `[read]` = I opened the fork code and the upstream diff and compared behavior; file:line cited.
  - `[idx]` = a scripted comparison: every `fn/struct/enum/const/type` identifier a PR's diff ADDS (non-test
    sources under `crates/` and `bindings/`) was checked against an identifier index of the whole fork tree.
    ABSENT means none of the PR's introduced non-test identifiers exist in the fork. This is weaker than
    `[read]` (it proves the new code is not there, not that the old bug is reachable); `[idx]` rows that
    drive a security call are flagged for a confirming read in the owning phase.
- Lesson (b): PRs in the 0.70.0 release notes that predate the v0.69.0 tag (#1391, #1424, #1272, #1417, #1415,
  #1430, #1437) were UPST12-window items. They are PRESENT/dispositioned in
  `.planning/phases/108-upst12-divergence-audit/108-DIVERGENCE-LEDGER.md` lines 349-355 and are NOT new.
- Lesson (c): all `git log` pathspecs below are exact paths, never `*name*` substrings.
- Vocabulary (from the 108 ledger): ABSORB / ADAPT / FORK-NATIVE-EQUIVALENT / SKIP / DEFER. Effort S/M/L.
  Windows relevance: applies / N/A-unix-only / adapt. Presence: ABSENT / PARTIAL / PRESENT.
- tool-sandbox PRs are dispositioned against ADR-116 (`proj/ADR-116-tool-sandbox-disposition.md`): Pole B
  (formalize fork-native) ratified 2026-09-08, Phase 120 execution pending. The fork has no
  `crates/nono-cli/src/tool-sandbox/` and no `command_policy.rs`; every tool-sandbox PR is therefore ABSENT by
  construction and is DEFER-to-P120 or FORK-NATIVE-EQUIVALENT, never a blind absorb.

## Headline

- 6 GHSAs: the fork is exposed to 4 (1 HIGH, GHSA-8r33, directly), partially to 1, and not to 1 (tool-sandbox,
  absent subsystem). One more (macOS socket deny) is exposed on macOS only. Details in Section 2.
- Beyond the GHSAs there are 6 silent security hardenings (host normalization, allowlist-before-DNS,
  `*`-crosses-`/`, pack name `..`, snapshot symlinks, silent dir-size errors) that upstream shipped without
  an advisory and the fork still lacks.
- Of 158 code-class commits, the majority are tool-sandbox, Unix-only, macOS-only, or TLS-intercept work that the fork
  does not take; about 60 PRs are worth adopting or adapting. A 7-phase UPST13 sequence is proposed in Section 3.

---

# Section 1: Feature Ledger

Columns: PR | rel = first release containing it | Win = Windows relevance | Presence with evidence |
Disposition | Effort. Commits are listed by PR number; every PR in the range that is not grouped at the end
of this section has a row.

## 1.A Proxy, network filtering, credentials (nono-proxy, net_filter, network_policy)

| PR | rel | Summary | Win | Fork presence (evidence) | Disposition | Eff |
|----|-----|---------|-----|--------------------------|-------------|-----|
| #1428 | 0.71 | Per-route request rate limiting `RouteRateLimiter` | applies | ABSENT `[idx]`: `RouteRateLimiter`, `RouteRateLimitConfig`, `RateLimitDecision` 0 hits in crates/ | ABSORB (uncovered-window item; see 2.B) | M |
| #1497 | 0.71 | A credential must not by itself enable the host filter | applies | ABSENT `[idx]` (test name `proxy_with_custom_credential`); semantic confirm needed in `crates/nono-cli/src/proxy_runtime.rs` | ABSORB after confirming read | S |
| #1392 | 0.71 | Reject upstream proxy combined with block-net | applies | ABSENT `[idx]`: `has_upstream_proxy`, `block_net_with_upstream_proxy_errors` 0 hits | ABSORB | S |
| #1474 | 0.71 | Support SOCKS proxies from environment | applies | ABSENT `[idx]` (no new fn names; behavior-only, needs read) | DEFER (low value, read first) | S |
| #1443 | 0.73 | Authenticated WebSocket tunneling for CONNECT/TLS-intercept routes (+ `..` dot-segment fix, GHSA-8r33 stage 1) | applies | ABSENT `[idx]`: `BodyFraming`, `CompiledUpgradeRule(s)`, `CredentialWebSocketRuleDef`. Fork `normalize_path` has no dot-segment loop (`crates/nono-proxy/src/config.rs:1376-1393`) | ADAPT: take ONLY the `normalize_path` dot-segment resolution now (via GHSA-8r33 phase); WebSocket tunnel itself DEFER (needs tls_intercept, absent) | S (slice) / L (rest) |
| #1589 | 0.73 | Redeem phantom nonces on absolute-form forward-proxy requests | adapt | ABSENT `[idx]`: `forward_http_matching_route_upstream_redeems_phantom`; fork has no `forward.rs` (108 ledger ADR-113/114 boundary) | SKIP (target subsystem absent) | - |
| #1673 | 0.74 | Honor `require_auth` on plain-HTTP forward path | adapt | ABSENT `[idx]`: `unauthenticated_forward_request`; same absent `forward.rs` | SKIP (target absent) | - |
| #1617 | 0.74 | Bound per-line reads of WebSocket upgrade response | adapt | ABSENT `[idx]`: `MAX_LINE_SIZE`, `read_line_limited` | DEFER with #1443 | S |
| #1675 | 0.74 | Check hostname allowlist BEFORE DNS resolution | applies | ABSENT `[read]`: fork resolves first, then filters: `crates/nono-proxy/src/filter.rs:92-106` (`lookup_host` precedes `check_host`) | ABSORB (DNS-exfil via disallowed names) | S |
| #1676 | 0.74 | Normalize hostnames (trailing dot, punycode, control chars) before deny/allow matching | applies | ABSENT `[read]`: `normalize_host`/`normalize_entry` 0 hits; fork matcher only `to_lowercase()` at `crates/nono/src/net_filter.rs:225` | ABSORB (needs `idna` dep; see 2.C) | S-M |
| #1709 | 0.75 | Honor `host:port` deny entries under wildcard allow | applies | ABSENT `[idx]`: `check_deny`, `normalize_authority_host`; fork `check_host` takes no port (`net_filter.rs:224`) | ABSORB | M |
| #1894 | 0.78 | Fail closed when upstream DNS returns no addresses | applies | PRESENT `[read]`: `crates/nono-proxy/src/connect.rs:98` (`if resolved.is_empty()`) | SKIP (already closed); add parity test only | S |
| #1828 | 0.76 | `*` in endpoint path patterns must stop at `/` | applies | ABSENT `[read]`: fork uses `Glob::new` (no `literal_separator`) at `config.rs:1170`, `:1314`, `:1364` | ABSORB (policy over-permit; see 2.C) | S |
| #1687 | 0.76 | Read chunked HTTP request bodies on L7 forward path | adapt | ABSENT `[idx]`: `read_request_body_chunked`, `has_chunked_transfer_encoding` | DEFER (verify reverse.rs body handling; forward.rs absent) | M |
| #1789 | 0.76 | Load declarative credentials from profiles | applies | ABSENT `[idx]` (tests only); behavior needs read in `crates/nono-cli/src/profile/mod.rs` | ABSORB after read | S |
| #1683 | 0.75 | Decode Basic auth for basic_auth phantom validation | adapt | ABSENT `[idx]`: `validate_phantom_token_basic` | DEFER (phantom-token model is tool-sandbox adjacent) | S |
| #1469 | 0.75 | `redeem_phantoms` by-value nonce redemption | adapt | ABSENT `[idx]`: `credential_name_for_value`; `redeem_phantoms` 0 hits | DEFER-to-P120 (phantom/tool-sandbox credential model) | M |
| #1489 | 0.75 | Configurable phantom format for prefix-sniffing clients | adapt | ABSENT `[idx]`: `BARE_NONCE_LEN`, `BrokerEntry`, `NamedEntry` | DEFER-to-P120 | M |
| #1849 | 0.77 | Always re-invoke credential source for ambient captures | adapt | ABSENT `[idx]`: `NamedValuePolicy` | DEFER-to-P120 | S |
| #1913 | 0.78 | Preserve query string on jwt-bearer `token_url` | applies | ABSENT `[idx]`: `token_request_target` | ABSORB (oauth2.rs exists in fork) | S |
| #1976 | 0.79 | Decode chunked client-credentials token responses | applies | ABSENT `[idx]`: test-only symbols; behavior in `crates/nono-proxy/src/oauth2.rs` needs read | ABSORB after read | S |
| #1585 | 0.72 | Fail closed on non-granted endpoint approvals in TLS intercept | adapt | ABSENT `[idx]`: `DecisionBackend`; no `tls_intercept` module (`crates/nono-cli/src/cli.rs:2361` documents absence) | SKIP (target absent) | - |
| #2068 | 0.80 | serverAuth EKU on minted TLS-intercept leaf certs | N/A | ABSENT `[idx]`: `minted_leaf_carries_server_auth_eku`; no tls_intercept | SKIP | - |
| #1672 | 0.74 | Honor profile `network.tls_intercept` in `nono proxy` | N/A | ABSENT `[idx]`: `ResolvedTlsInterceptOptions` | SKIP (no tls_intercept) | - |
| #1674 | 0.74 | Stop leaking orphaned proxy-CA Keychain items | N/A-macos | ABSENT `[idx]`: `cert_in_keychain`, `SecTrustSettingsRemoveTrustSettings` | SKIP (macOS + tls_intercept) | - |
| #1682, #1766 | 0.75/0.76 | Skip/disable network audit buffer for `--no-audit`/standalone proxy | applies | ABSENT `[idx]`: `default_enable_network_audit` | ABSORB (tiny, with proxy bundle) | S |
| #1686 | 0.75 | `--extends` on `nono proxy` | applies | ABSENT `[idx]`: `profile_extends_merges_allow_domain` | ABSORB | S |
| #1992 | 0.79 | Render proxy network denials in diagnostic footer | adapt | ABSENT `[idx]`: `format_network_denial_guidance`, `MAX_RENDERED_DENIALS` | ADAPT (ADR-86 D-02: Windows denial render stays CLI-side) | M |
| #1902 | 0.78 | Pass AF_UNIX through in proxy-only mode | N/A-unix | ABSENT `[idx]`: `network_notification_out_of_scope` | SKIP (Unix sockets) | - |

## 1.B Profiles, policy, config

| PR | rel | Summary | Win | Fork presence (evidence) | Disposition | Eff |
|----|-----|---------|-----|--------------------------|-------------|-----|
| #1580 | 0.73 | Glob patterns in filesystem path fields | adapt | ABSENT `[idx]`: `expand_glob_deny_paths`, `add_glob_deny_rules`, `escape_glob_literal`, `abs_glob` | ADAPT (Windows path semantics: case-insensitive, `\`, drive roots, `\\?\`) | L |
| #1692 | 0.75 | Glob patterns for env-var and hostname allow/deny lists | applies | ABSENT `[idx]`: `environment_accepts_multi_wildcard_patterns` | ABSORB (hostname half pairs with 1.A net_filter) | M |
| #1607 | 0.73 | Add profile-schema fields missing from Rust model | applies | ABSENT `[idx]`: `assert_schema_properties` | ABSORB (schema/model parity test) | S |
| #1533 | 0.71 | Child overrides base in `env_credentials` by destination env var | applies | ABSENT `[idx]`: `env_credentials_child_overrides_base_by_destination_env_var` | ABSORB | S |
| #1536 | 0.71 | Resolve symlinked parent `extends` | adapt | ABSENT `[idx]`: `parse_file_backed_profile` | ADAPT (Windows symlink/junction parent) | S |
| #1571 | 0.72 | Preserve user-profile source context | applies | ABSENT `[idx]` (no new idents) | ABSORB after read | S |
| #1516 | 0.71 | Include all Unix-socket grant fields in JSON output | N/A-unix | ABSENT `[idx]` | SKIP | - |
| #1685, #1935 | 0.75/0.79 | Show resolved `command_policies` / session hooks in `profile show` | adapt | ABSENT `[idx]`: `has_non_command_fields`; fork has no `command_policies` | SKIP (hooks half: DEFER) | - |
| #1702, #1703 | 0.75 | Draft-profile extends warning; `profile promote` for existing profiles | applies | ABSENT `[idx]`: `draft_extends_draft_only_base_fails_closed`, `verify_base_h*` | ABSORB (draft-profile workflow) | M |
| #1749 | 0.75 | Expand `$WORKDIR/$HOME` in session-hook script paths | adapt | ABSENT `[idx]` | ABSORB (Windows `%VAR%` form to be decided) | S |
| #1917 | 0.79 | `diagnostics.redaction.extra_env_vars` | applies | ABSENT `[idx]`: `RedactionConfig` | ABSORB (secrecy hardening; nono/audit.rs already has `ScrubPolicyDiff`) | M |
| #1931 | 0.79 | Accept `keyring://` URIs in custom `credential_key` | applies | ABSENT `[idx]` | ABSORB | S |
| #1582 | 0.72 | Remove openclaw/swival built-in profiles | applies | ABSENT `[idx]` | SKIP (fork profile set is fork-curated) | - |
| #1547, #1820, #1837, #1950/#2085 | 0.72-0.80 | Claude Code config handling: allow config files, `CLAUDE_CONFIG_DIR`, legacy sync, Keychain service | adapt | ABSENT `[read]`: `CLAUDE_CONFIG_DIR` 0 hits in crates/ | DEFER (Windows Claude path model differs; re-evaluate with sandbox-the-tools hook flow) | M |
| #1738, #1764, #1769, #1806, #1953, #1990, #1991, #2013, #2005 | 0.75-0.79 | Platform policy-group fixes (deny-glob warning text, Seatbelt `**` regex, /Volumes grant, NSS, man/apropos, Snap, fonts, MIME, musl O_PATH) | N/A | ABSENT `[idx]` | SKIP (Linux/macOS-only data; #1769 /Volumes macOS) | - |
| #1826 | 0.77 | Remove ALL legacy aliases and deprecation shims (breaking) | adapt | PARTIAL `[read]`: fork still carries `crates/nono-cli/src/deprecated_schema.rs`, `deprecated_policy.rs`, `command_blocking_deprecation.rs`, and many `serde(alias=...)` sites (`profile/mod.rs:672,693,922,1878,1909,1918,1950,1955`) | See Section 5 (NEP-0001) | M |
| #1871 | 0.78 | Remove remaining deprecated surfaces (breaking) | adapt | PARTIAL `[idx]`: `legacy_version_field_is_rejected` | See Section 5 | M |
| #1973 | 0.79 | Remove legacy Claude hook cleanup (breaking) | adapt | PARTIAL: fork `hooks.rs`/`claude_code_hook.rs` hold Windows-specific hook install | See Section 5 | S |
| #1543 | 0.71 | Remove deprecated `nono learn` | adapt | PRESENT `[read]`: fork `learn.rs`, `learn_runtime.rs`, `learn_windows.rs` (fork-native Windows learn) | SKIP: fork keeps learn (Windows learn is fork-native) | - |
| #1860 | 0.77 | Validate localhost port range for zero end and inverted range | applies | PARTIAL `[read]`: fork checks only `start == 0` (`crates/nono/src/capability.rs:1165`, `:1349`); no `end == 0` / `end < start` check | ABSORB (inverted range silently expands to nothing; WFP emitter path must fail secure) | S |

## 1.C Sandbox, policy engine, supervisor (core + exec)

| PR | rel | Summary | Win | Fork presence (evidence) | Disposition | Eff |
|----|-----|---------|-----|--------------------------|-------------|-----|
| #2026, #2041 | 0.79/0.80 | macOS: recursive socket deny under denied directories; bypassed-sockets allow (GHSA-q7m6) | N/A-macos | ABSENT `[read]`: `emit_macos_deny_rules_for_path`, `emit_macos_socket_bypass_rules` 0 hits; fork emits exact-path only at `crates/nono-cli/src/policy.rs:794` | ABSORB (macOS tier; cross-target gate) | M |
| #2019 | 0.79 | File grants negate `filesystem.deny` (#1949); `EffectiveDenyPolicy` | adapt | PARTIAL `[idx]`: `EffectiveDenyPolicy`, `AppliedBypass`, `FinalizedCaps` ABSENT; commit body is macOS-keychain-led | DEFER pending spike: does a Windows file grant defeat a deny? (S spike) | M |
| #1539, #2093 | 0.71/0.80 | macOS keychain: group caps must not bypass `deny_keychains_macos`; command-level `keychain_access` | N/A-macos | ABSENT `[idx]`: `CommandKeychainAccess` | #1539 ABSORB (macOS policy leak, S); #2093 SKIP (needs command_policies) | S |
| #1590, #1636 | 0.72/0.74 | Linux static seccomp network baseline; arch guard on all filters | N/A-linux | ABSENT `[idx]`: `ArchGuarded`, `AUDIT_ARCH_I386`, `BPF_JSET` | ABSORB at Linux tier only (security-adjacent; cross-clippy gate) | M |
| #1631, #2042 | 0.74/0.80 | Landlock V4+ proxy-only destination check; open ports in proxy fallback | N/A-linux | ABSENT `[idx]` | ABSORB at Linux tier | S |
| #1654, #1762, #1776 | 0.74-0.76 | Unix-socket node validation; env expansion anywhere in socket path; multi-hop symlink resolution in fs grants | #1776 adapt | ABSENT `[idx]`: `OpenedPathRule`, `collect_symlink_hops`, `MAX_SYMLINK_HOPS` | #1654/#1762 SKIP (Unix); #1776 ADAPT (Windows reparse-point/junction chains; Path Security rule) | M |
| #1639 | 0.74 | Enforce peer-UID check in `SupervisorSocket::bind()` | N/A-unix | ABSENT `[idx]`: `check_peer_uid`; Windows uses DACL-gated pipes (`crates/nono/src/supervisor/socket_windows.rs`) | SKIP (FORK-NATIVE-EQUIVALENT: pipe DACL) | - |
| #1637, #1657 | 0.74 | macOS hex-suffix atomic temp files; allow unlink for atomic write temp files | N/A-macos | ABSENT `[idx]` | DEFER (macOS tier) | S |
| #1722, #1455, #1448 | 0.70-0.75 | `Refer` on exec gate; `$PATH` metadata read; survive atomic `resolv.conf` replacement | N/A-unix | ABSENT `[idx]`: `StaleFileGrant`, `add_path_metadata_dir` | SKIP | - |
| #1876 | 0.78 | macOS: opt out of implicit DNS grants (also FFI `nono_capability_set_block_dns`) | N/A-macos | ABSENT `[idx]`: `block_dns`, `dns_enabled`, `nono_capability_set_dns_enabled` | DEFER (touches `bindings/c`; both binding repos must be rebuilt) | M |
| #1737 | 0.76 | Allow fire-and-forget child processes (+ lineage, session-state) | adapt | ABSENT `[idx]`: `ACTIVE_TOOL_SANDBOX_STATE`, `MAX_SESSION_LINEAGE_ENTRIES` | DEFER-to-P120 (93-symbol tool-sandbox-coupled change) | L |
| #1825 | 0.77 | CLONE_FILES bootstrap for network-notification sessions | N/A-linux | ABSENT `[idx]`: `Bootstrap` | SKIP | - |
| #1942 | 0.79 | Keep session temp files alive against OS reaper | N/A-unix | ABSENT `[idx]`: `PreparedTempKeepalive` | SKIP (Unix tmp reapers) | - |
| #2033 | 0.80 | Harden approval IDs (atomic seq), orphan reaping, lexical `why` | adapt | ABSENT `[idx]`: approval-id counter in tls_intercept; `owned_children` module | ABSORB the approval-id uniqueness idea into fork's approval path; rest SKIP; fork already has `crates/nono-cli/src/owned_children.rs` | S |
| #2047 | 0.80 | Separate network-denial throttling from policy enforcement | adapt | ABSENT `[idx]`: `DenialAuditSource`, `NETWORK_DENIAL_AUDIT_DEFAULT_RATE` | ADAPT (pairs with Windows telemetry path; see ADR-86 D-02) | M |
| #1254 | 0.70 | PTY handoff around capability-elevation prompt (uncovered-window) | adapt | ABSENT `[idx]`: `request_approval_with_relay_paused`; fork has `crates/nono-cli/src/pty_proxy_windows.rs` | ADAPT (ConPTY handoff) | M |
| #1527 | 0.74 | Preserve terminal output during capability approval | adapt | ABSENT `[idx]`: `relay_ready_master_output_once` | ADAPT with #1254 | S |
| #1564 | 0.72 | Update `PWD` with `--workdir` | adapt | ABSENT `[idx]`: `child_pwd_for` | ABSORB (Windows: `CD`/cwd env semantic check) | S |
| #1521 | 0.71 | Allow non-UTF-8 command-line arguments | adapt | ABSENT `[idx]`: `build_execve_argv` (Unix execve) | ADAPT (Windows = UTF-16/WTF-8 `OsString`) | M |
| #1801, #2040 | 0.76 | Route tracing warnings to stderr | applies | ABSENT `[idx]` (no new idents) | ABSORB (tiny; confirm fork tracing sink) | S |
| #1804 | 0.78 | Save-prompt failures must not override child exit code | applies | ABSENT `[idx]`: `preserve_child_exit_after_profile_save` | ABSORB | S |
| #1896 | 0.78 | Reject `.` and `..` in pack namespace/name | applies | PARTIAL `[read]`: `validate_package_component` accepts `.` (`crates/nono-cli/src/package.rs:302-313`), so `..` passes; `package_install_dir` has no containment check (`:323-325`) | ABSORB (path traversal in pack store; see 2.C) | S |

## 1.D Audit, attestation, diagnostics, undo, UX

| PR | rel | Summary | Win | Fork presence (evidence) | Disposition | Eff |
|----|-----|---------|-----|--------------------------|-------------|-----|
| #1538 | 0.71 | Platform enrollment and audit delivery (82 symbols; touches CR-02 `crates/nono/src/audit.rs`) | applies | ABSENT `[idx]`: `AuditIngestEnvelope`, `AuditIngestReceipt`, `AuditSyncArgs`, `AuditStatusArgs` | DEFER: operator decision (new outward-delivery surface; collides with fork's `audit_attestation.rs`/receipts) | L |
| #1596 | 0.74 | Propagate errors after unparseable ledger | applies | PARTIAL `[read]`: core already errors on bad ledger lines (`crates/nono/src/audit.rs:895`, `:974` use `map_err`); ABSENT `FINALIZATION_FAILURE_EXIT_CODE`, `FinalizeOutcome` (CLI exit-code wiring) | ADAPT: take the exit-code/unrecorded-state wiring | M |
| #1603 | 0.73 | Per-variant golden vectors for `AuditEventPayload` | applies | ABSENT `[idx]` (test fixtures) | ABSORB (guards audit wire-compat vs fork-added variants incl. `PolicyOverrideApplied`) | M |
| #1641 | 0.74 | Surface subtool audit (`CommandPolicySummary` etc.) | adapt | ABSENT `[idx]`: `CommandPolicyCommandSummary`, `CommandPolicyOutcome` (note fork `audit.rs:117` has a different `CommandPolicy` variant) | DEFER-to-P120 | M |
| #1525 | 0.71 | Record/show seccomp capability decisions (uncovered-window) | N/A-linux | ABSENT `[idx]`: `load_capability_decisions`, `print_capability_decision` | SKIP on Windows; Linux tier optional | S |
| #2010 | 0.79 | Audit approval-backend decisions BEFORE file operations | applies | ABSENT `[idx]` (ordering fix, no new idents) | ABSORB after read (audit-before-act is a security property) | S |
| #1677 | 0.74 | Configurable approval backend for supervised-mode prompts | adapt | PARTIAL `[read]`: `ApprovalBackend` trait exists (`crates/nono/src/lib.rs:139`); ABSENT `resolve_supervised_approval_backend`, `build_approval_registry_from` | ADAPT (Windows supervisor prompt routing) | M |
| #1879 | 0.78 | Backend-signed approval webhooks with submit-and-poll | applies | ABSENT `[idx]`: `ApprovalBackendAuth`, `CanonicalFixture` | DEFER (large new network surface; after #1677) | L |
| #1819 | 0.76 | `audit cleanup --max-total-size` | applies | ABSENT `[idx]`: `max_total_size_split_at` | ABSORB | S |
| #1862 | 0.78 | Harden `calculate_dir_size` against silent errors and symlink cycles | applies | PRESENT-VULNERABLE `[read]`: `crates/nono-cli/src/audit_session.rs:342-350` swallows walk errors with `filter_map(|e| e.ok())` | ABSORB | S |
| #1493 | 0.71 | Skip symlinks when walking snapshots (undo) | adapt | ABSENT `[idx]`: `WalkResult`; fork `undo` walker follows per its own policy | ABSORB/ADAPT: confirm junction/reparse handling on Windows | S |
| #1816 | 0.76 | Gate diagnostic remedies on observed evidence | applies | ABSENT `[idx]`: `has_observed_path_evidence`, `format_allow_net_help_line` | ADAPT (ADR-86 D-02 carve-out) | M |
| #1941, #1541 | 0.71/0.79 | Keep protected-root attempts out of denial guidance; do not widen grant suggestions to `$HOME`/XDG roots | applies | ABSENT `[idx]`: `is_sensitive_root` | ABSORB (prevents UX steering users into over-broad grants; least-privilege) | S |
| #1554, #1556, #1638, #1751, #1873 | 0.72-0.78 | `nono why` correctness: fail on unresolvable net policy, report deny paths, union read+write, evaluate `deny_domain`, volatile `/proc/self` aliases | adapt | ABSENT `[idx]`: `deny_paths_as_paths`, `covering_access_union`, `check_domain_deny`, `is_volatile_alias` | ABSORB as one `why` bundle (#1873 SKIP: `/proc` aliases) | M |
| #1852, #1863, #2f3d3440, #99d08cb2 | 0.77 | Type-ahead / unhandled-key guards on denial selector and consent prompts | adapt | ABSENT `[idx]`: `DENIAL_SELECTOR_INPUT_DELAY`, `CONSENT_INPUT_DELAY`, `TermiosRestoreGuard` | ADAPT (Termios is Unix; Windows console-mode equivalent; consent-prompt type-ahead is a real confirm-by-accident risk) | M |
| #1222 | 0.70 | Offer to save denied open-url origins on exit | adapt | ABSENT `[idx]`: `UrlDenial`, `SupervisorDenials` | DEFER | M |
| #1508 | 0.70 | Suppress `X-Nono-UUID` when update check opted out | applies | ABSENT `[idx]`: `update_check_opted_out` | ABSORB (privacy; fork has `registry_client.rs`) | S |
| #1656, #2022 | 0.74/0.79 | Remote session connect/ps; launch/attach to remote agent sessions | adapt | ABSENT `[idx]`: `AttachOutcome`, `AcceptedRun`, `AltScreenTracker` | FORK-NATIVE-EQUIVALENT: fork ships persistent daemon `nono-agentd` (`crates/nono-cli/src/agent_daemon/`); do not absorb, revisit only for protocol interop | - |
| #1477 | 0.70 | Route attach socket through symlink (sun_path limit) | N/A-unix | ABSENT `[idx]`: `SUN_PATH_MAX` | SKIP | - |
| #1807 | 0.76 | Preserve file permissions on write_file wiring copy | adapt | ABSENT `[idx]`: `sync_permissions`, `safe_perms` | ADAPT (Windows ACL/attribute semantics) | S |
| #1550 | 0.71 | Collapse command-not-found warnings | N/A | tool-sandbox | SKIP | - |

## 1.E Tool-sandbox (ADR-116 Pole B; Phase 120 pending)

All ABSENT by construction (no `tool-sandbox/` module, no `command_policy.rs` in the fork). Disposition for the
whole group: DEFER-to-P120 or FORK-NATIVE-EQUIVALENT per ADR-116; none is ABSORBed in UPST13.

| PRs | Count | Evidence of absence | Disposition |
|-----|------:|---------------------|-------------|
| #1475, #1452, #1464, #1453, #1467, #1492, #1440, #1476(split), #1650, #1780, #1981, #2002, #2024 | 13 | `[idx]` zeros: `add_interpreted_script_read`, `CapturedNonceShape`, `apply_export_env`, `add_optional_unix_socket_bind`, `ScopedProxyRuntimes`, `ELF_LIB_CACHE`, `ambient_credential_with_aws_auth_rejected` | DEFER-to-P120 |
| #1364 | 1 | `InterceptRuleMatchConfig` 0 hits | DEFER-to-P120 |
| #2105 | 1 | SHA-256 executable pinning: `command_resolution_accepts_matching_sha256_pin` 0 hits; requires `command_policies` | DEFER-to-P120 (idea worth carrying: pin by hash; note for Windows Authenticode/hash gate design) |
| #1733, #1895 | 2 | Host-side broker PATH sanitization: `BROWSER_OPENER`, `PATH_LOCK`, `broker_command_errors_when_sanitized_path_is_empty` 0 hits | DEFER-to-P120 (security idea transferable to fork broker `nono-shell-broker`: refuse empty/sanitized-away PATH) |
| #1696, #1955 | 2 | Docs/examples for tool sandbox | SKIP |
| #1417, #1415, #1437, #1391, #1424, #1272, #1430, #1426 | 8 | PRESENT/dispositioned in 108 ledger lines 349-355 (UPST12 window) | not new |

## 1.F Grouped, not individually rowed

- Dependency bumps (84 commits, `chore(deps)`/`build(deps)`/`fix(deps)`): grouped. Two carry security weight and
  are individually flagged: `#1581` event-listener RUSTSEC-2026-0221 and `#1544` aws-lc-rs 1.17.3; plus
  `#1915` rustls/chacha20 and `#2106` quinn-proto 0.11.18, `#2099` h2 0.4.20, `#2060` sigstore-sign 0.11 to 0.14
  (API-breaking for fork attestation code). Fork Cargo.lock should be refreshed with a `cargo update` plus
  `cargo audit`, not by cherry-picking commits; `sigstore-sign 0.14` needs a read of `crates/nono/src/trust/`.
- CI / release engineering (10 `ci:` + 17 chore/release/test): COPR validation, musl artifact, macOS notarization
  (#1483), runbook (#1914), ShellCheck (#1934), integration suite on PRs (#1872), ENV_LOCK (#1972), hermetic git
  (#1470), shared integration harness (#1597, 62 symbols, test-only). Fork has its own release.yml, Azure Trusted
  Signing, and Windows harness: SKIP, except mine #1972/#1470 for flaky-test ideas.
- Docs (22): sandbox policy taxonomy (#1993), security model (#1734, #1747 SECURITY.md), NEP process (#1743),
  NEP-0001..0005 adds. Fork follow-up: re-read `SECURITY.md` wording for the fork's own boundary statement (Phase 119).
- Nix (4: #1784, #1823, #1936, #2028): SKIP (no Nix distribution for the fork).
- Packaging: `#1979` AUR URL fix: SKIP.

## 1.G Coverage reconciliation

- Non-merge commits in `v0.69.0..v0.80.0`: 293. Reconciliation script classes a commit as code-class when its
  subject is not `chore(deps)`, `build(deps)`, `fix(deps)`, `ci`, `docs`, `chore(nix)`, `chore: release`,
  `chore(github)`, `test`, or `chore: refresh`: 158 code-class, 135 grouped in 1.F (deps about 84, docs about 22,
  ci about 10, chore/release/test about 17, nix 4; the per-class counts are approximate because two regexes
  were used).
- Scripted check (`comm` of every PR number in the range against every `#NNNN` in this document): all 151
  code-class commits that carry a PR number appear in this document (0 missing). Of the 7 without a PR number, 3 are
  ordinary commits: `2f3d3440` (selector type-ahead, rowed with #1852/#1863), `99d08cb2` (consent
  type-ahead, same row), and `92834958` (attach socket via symlink, rowed as #1477). The 4 "Merge commit from
  fork" commits (a931c7d9, 61cd22bf, 1a089f84, fb450213) are the GHSA fixes, handled in Section 2.
- The 8 UPST12-window PRs in the 0.70.0 notes are already dispositioned in the 108 ledger.
- Small commits dispositioned only by mention (test-only or trivial): #1499 (PR template), #1697/#1698/#1707
  (README), #1605 (test literal), #1606 (own capability-state file read: ABSORB with Phase 122 if Windows needs
  it, S), #2005 musl, #1802 cgroup sweep (Linux), #1750 ptrace hint (Linux). No significant unaccounted commit.
  Residual risk: `[idx]` rows with zero new identifiers (#1474, #1571, #1606, #2010, #1801) need a confirming read
  in the owning phase.

---

# Section 2: Security Advisory Exposure

Method: for each GHSA, identify the vulnerable pattern from the upstream fix diff, then read the fork's
equivalent code. Fork exposure is stated per platform tier, because the fork's Windows backends (AppContainer,
WFP service, broker, daemon) share the proxy, profile, pack, and policy code with Unix but not the Landlock,
Seatbelt, or tool-sandbox code.

## 2.A Per-advisory verdicts

| GHSA | Upstream sev | Fix commit | Vulnerable in fork? | Shared vs platform | Fork severity | Priority | Disposition |
|------|-------------|-----------|---------------------|--------------------|---------------|----------|-------------|
| GHSA-8r33-hr9m-69wh | HIGH | `61cd22bf` (stage 2: `;`/`\`/`%2e`/double-encoding) and `0905d0d9` (stage 1: `..` dot-segments, inside the WebSocket PR) | YES, both stages | Shared (nono-proxy) | HIGH on all tiers incl. Windows | P0 | ABSORB (S-M) |
| GHSA-wjv5-93q3-xm73 | HIGH | `a931c7d9` | NO (subsystem absent) | tool-sandbox only | N/A | none | SKIP; carry a class note to P120 |
| GHSA-6542-g6qc-gj95 | medium | `fb450213` | YES | Shared (pack verification) | MEDIUM on all tiers incl. Windows | P1 | ABSORB (S) |
| GHSA-222m-44fg-jx8g | medium | `1a089f84` | YES, Unix tier only | Unix arm only; dead code on Windows | MEDIUM (Linux/macOS), N/A Windows | P2 | ABSORB at Unix tier (S) |
| GHSA-7cwr-ghvv-24jf | medium | `1a089f84` (same commit) | PARTIAL, Unix tier only | Unix arm only | LOW-MEDIUM (Linux/macOS), N/A Windows | P2 | ADAPT/verify (S) |
| GHSA-q7m6-rr8w-vjff | medium | `301d2c20`, `d34f7a28` | YES, macOS only | macOS Seatbelt emit in policy.rs | MEDIUM (macOS), N/A Windows/Linux | P1 (macOS tier) | ABSORB (M) |

### GHSA-8r33-hr9m-69wh (HIGH): endpoint-policy path normalization diverges from upstream normalization

- Pattern: the credential proxy matches `endpoint_rules` against a normalized path but forwards the raw path.
  Stage 1: `..` is not resolved, so `/home/../root` matches `/home/**` yet the upstream resolves it to `/root`.
  Stage 2 (survives the stage-1 fix): `..;x` is a servlet path parameter; the upstream strips `;x` and treats `..`
  as a dot-segment.
- Fork evidence `[read]`:
  - `crates/nono-proxy/src/config.rs:1376-1393` `normalize_path`: query strip, percent-decode, split on `/`,
    drop empty segments, rejoin. NO `.`/`..` handling (stage 1 present). `;` untouched (stage 2 present).
  - Match sites: `CompiledEndpointRules::is_allowed` (`config.rs:1183-1190`, calls `normalize_path` at 1187) and
    `CompiledEndpointPolicy::evaluate` (`config.rs:1273`). Gate in the reverse proxy at
    `crates/nono-proxy/src/reverse.rs:119` (`route.endpoint_rules.is_allowed(&method, &upstream_path)`), with the
    policy evaluation at `reverse.rs:142-146`.
  - The raw `upstream_path` is what is forwarded. The fork's only `..` checks are host-name (`config.rs:439`)
    and `validate_capture_field_path` (`config.rs:864-870`, a JSON field path, not a URL); neither is on the endpoint-rule path.
  - `path_is_ambiguous` 0 hits in the fork (confirms the stage-2 fix is absent). `CompiledUpgradeRules` also
    absent, so only 2 of upstream's 3 patched sites exist here.
- Impact: an agent with a route whose rules say "only `/v1/public/**`" can reach any path on that credential-
  injected upstream (`/v1/public/../secrets/token`), with the injected credential. Same exposure on Windows
  because nono-proxy is cross-platform and Windows egress is forced through the proxy by WFP.
- Fix scope: port `path_is_ambiguous`, the dot-segment loop from `0905d0d9` (only the `normalize_path` hunk),
  the three call-site checks, and the end-to-end servlet-style test. Add #1828 (`literal_separator(true)`, see
  2.C) in the same plan because both edit the same three `Glob::new` / match sites.
- Perturbation proof requirement (P117 lesson): the plan must include a test that FAILS on the current fork
  (`/api/public/../admin` and `/api/public/..;x/admin` allowed) and passes after, and must assert across BOTH
  match sites (`is_allowed` and `evaluate`), not by scanning one function by name.

### GHSA-wjv5-93q3-xm73 (HIGH): tool-sandbox shim falls through to the nono CLI

- Pattern: a shim is a byte-copy of the `nono` binary; if broker env vars are absent it runs `Cli::parse()` on the
  shim's argv.
- Fork evidence `[read]`: `maybe_run_internal_tool_sandbox_entrypoint` and `NONO_TOOL_SANDBOX_SOCKET` 0 hits in
  crates/. No `crates/nono-cli/src/tool-sandbox/`. The fork's only brokered launch arm is the separate binary
  `crates/nono-shell-broker/src/main.rs` (Windows `parse_args` then `run`, non-Windows stub exits 1 at
  `main.rs:25-32`), which is not a copy of `nono` and never reaches `Cli::parse()`
  (`crates/nono-cli/src/main.rs:204` is the only CLI parse site).
- Verdict: not vulnerable; the byte-copy-of-CLI design that creates the class does not exist.
- Class note for Phase 120: if Pole B ever introduces a self-copy shim, the entrypoint must refuse (not fall
  through) when its handshake is missing. Record as an acceptance criterion in P120, not a UPST13 task.

### GHSA-6542-g6qc-gj95 (medium): bundle entry with unresolvable `installed_path` skips Sigstore verification

- Fork evidence `[read]`: `crates/nono-cli/src/profile_runtime.rs:319-324` validates the path then
  `if !artifact_path.exists() { continue; }`. This is the pre-fix code, byte for byte. The hash loop in
  `verify_profile_packs` still passes, so SHA256 passes while signer-identity verification is skipped.
- Shared code: pack install/verify runs on Windows (registry packs, `registry_client.rs`).
- Fix: replace `continue` with a `PackageInstall` error ("points at a missing path ... reinstall with nono pull
  --force") and add `verify_stored_bundles_rejects_entry_with_unresolvable_installed_path`. One-line semantic
  change. Fail-secure principle in CLAUDE.md applies directly.

### GHSA-222m-44fg-jx8g (medium): `@git:hooks-path`/`@git:files` trust agent-writable git config

- Fork evidence `[read]`: `crates/nono-cli/src/dynamic_tokens.rs:349` `parse_paths_from_stdout(stdout)` takes no
  capability set; trusted scopes are `global` and `system` (`:359`), and values for `core.hooksPath`,
  `core.attributesFile`, `core.excludesFile`, `commit.template`, `include*.path` are granted
  (`:349-405`) with no check that the origin file is writable by the agent. Upstream's fix threads `outer_caps`
  and drops values whose origin is covered by a Write capability.
- Reachability: `expand_dynamic_tokens` is only called from the Unix arm (`capability_ext.rs:716,733,767,784`,
  gated `cfg(any(linux, macos))`); on Windows the module is dead code (`dynamic_tokens.rs:32-38`). No built-in
  profile in `crates/nono-cli/data/policy.json` uses `@git:` tokens, so exposure needs a user/pack profile that
  opts in and an agent-writable `$HOME` from a prior session.
- Priority P2: Unix tier only, opt-in surface. Fix alongside 7cwr.

### GHSA-7cwr-ghvv-24jf (medium): `@git:common-dir` follows an unconstrained `.git` gitdir pointer

- Upstream pattern: manual read of a `.git` file's `gitdir:` pointer (`resolve_git_dir`), then grant the target.
- Fork evidence `[read]`: `resolve_git_dir` 0 hits. The fork resolves via `git rev-parse --git-common-dir` /
  `--show-toplevel` subprocess (`dynamic_tokens.rs:83-98`, `:248-262`), i.e. git's own repository discovery,
  which is one of the two remediations the advisory suggests. Residual: git itself accepts a planted
  `gitdir:` pointer to any directory that is a valid git dir (HEAD + objects), so an attacker-planted
  pointer to another real repository still yields a grant. The narrow class (arbitrary protected directory
  that is not a git dir) is closed by git validation.
- Verdict: PARTIAL, residual LOW. Same Unix-only reachability as 222m. Fix: add an "already covered by the
  agent's capability set" check after resolution. P2.

### GHSA-q7m6-rr8w-vjff (medium): macOS `filesystem.deny` on a directory does not block Unix-socket connects beneath it

- Fork evidence `[read]`: `crates/nono-cli/src/policy.rs:794` emits only
  `(deny network-outbound (path "<escaped>"))` (exact path) inside the macOS `emit_deny_rules` closure
  (`:773-796`). `emit_macos_deny_rules_for_path`, `emit_macos_socket_bypass_rules` 0 hits. The `subpath` filter is
  used for the file rules but not for the network rule, exactly the described gap. Note the fork's own comment at
  `:785-791` says "Use (path ...) not (subpath ...)", which is the root cause upstream reversed.
- Scope: Seatbelt only. The fork is Windows-first but still ships a macOS backend; real exposure for macOS users.
- Fix: port `301d2c20` then `d34f7a28` together (the second adds bypass handling for explicitly granted sockets;
  taking only the first would break legitimate sockets). Requires the cross-target gate
  (`cargo-zigbuild clippy --target x86_64-apple-darwin`) because the files are cfg-gated.

## 2.B Uncovered-Window Finding (carried forward)

Source: `.planning/phases/116-tool-sandbox-divergence-audit-disposition-adr/116-DIVERGENCE-LEDGER.md`, section
"Uncovered-Window Finding" (lines 1134-1166); requirement home `.planning/REQUIREMENTS.md:158` (FUT-08).
Twelve commits touch a named carve-out surface but fall outside both the 108 window (ends v0.69.0) and 116's
tool-sandbox surface. 116 deliberately did not disposition them. This document does NOT resolve them; it
supplies the evidence a first UPST13 phase needs. Interaction column = later v0.70.0-v0.80.0 changes to the same
files or symbols.

| sha | PR | Subject | Carve-out | Fork presence (symbol evidence) | Interaction with v0.70-v0.80 |
|-----|----|---------|-----------|----------------------------------|------------------------------|
| `c5c7f56e` | #1538 | platform enrollment + audit delivery | CR-02 / v3.2 `crates/nono/src/audit.rs` | ABSENT: `AuditIngestEnvelope`, `AuditIngestReceipt`, `AuditSyncArgs` 0 hits | audit.rs touched later by #1596, #1603, #1641, #1993 (5 commits total); #1641 `CommandPolicySummary` variants collide conceptually with fork `audit.rs:117` `CommandPolicy` |
| `e9c17607` | #1497 | credential must not enable host filter | proxy fork-preserve | ABSENT (test name only); semantic read needed | proxy_runtime.rs touched 20x, server.rs 15x in range |
| `ebdbe4c9` | #1428 | per-route rate limiting | proxy / endpoint-policy / TLS | ABSENT: `RouteRateLimiter` 0 hits | same files as GHSA-8r33 fix; `config.rs` 9 commits |
| `b3b048bf` | #1392 | reject upstream proxy with block-net | proxy fork-preserve | ABSENT: `block_net_with_upstream_proxy_errors` | proxy_runtime.rs churn; later #1826 removes aliases in the same flags |
| `46bcfbb9` | #1127 | wire `--allow-endpoint` to credential routes | proxy fork-preserve | PARTIAL: flag exists (`crates/nono-cli/src/cli.rs:2131`); route wiring not read | #1705 (inline custom credential routes in `--config`) builds on it |
| `cdeeb5b9` | #983 | HTTP/2 for reverse proxy + credential injection | proxy / endpoint / TLS | PARTIAL: `enable_h2` in the upstream pool only (`crates/nono-proxy/src/pool.rs:125,209`); no h2 server side in reverse.rs | reverse.rs touched 6x; #1443 WebSocket extends the same path |
| `72bcfd66` | #1225 | NetworkIntent, remove ProxyOnly placeholders | proxy fork-preserve | PRESENT: `enum NetworkIntent` at `crates/nono-cli/src/launch_runtime.rs:160`; `capability_ext.rs:1053` comment | #1902, #1826 touch network flags |
| `08ca19a8` | #1243 | match wildcard credential upstream routes | proxy / endpoint | PRESENT (behavior): wildcard-prefix route patterns documented at `crates/nono-proxy/src/route.rs:335` | route.rs touched 4x (#1437-class) |
| `5b8e94da` | #1207 | warn on 9P filesystem capability path | `linux.rs` invariants | PRESENT: 9P/v9fs magic at `crates/nono/src/sandbox/linux.rs:417` | linux.rs touched 8x in range |
| `9ce74e92` | #1210 | exempt IPC fd from sendmsg trapping | `linux.rs` / ADR-111 | PARTIAL, different mechanism: fork comments `linux.rs:2509,2712,2798` say the filter is a pure allowlist with no fd-based exemption | #1590 and #1636 rework the same seccomp filters |
| `062344a9` | #1525 | record/show seccomp capability decisions | ADR-111 | ABSENT: `load_capability_decisions` 0 hits | Linux-only; supervisor_linux.rs touched 8x |
| `46db3ffb` | #1254 | PTY handoff around approval prompt | ADR-111 | ABSENT: `request_approval_with_relay_paused` 0 hits | #1527 and #1852/#1863 prompt work continues the thread |

Reading: 5 of 12 are already present in the fork (so the finding is smaller than it looked: #1225, #1243,
#1207, plus partials #1127 and #1210); 7 are genuinely absent, of which #1428, #1392, #1497 are proxy hardening
that this review recommends ABSORBing, #1538 is a strategic operator call, #1525 is Linux-only, #1254 is
Windows-adaptable. Input to the roadmap's first phase (Phase A in Section 3), which should carry a
per-commit disposition table as its audit deliverable. Not resolved here.

## 2.C Non-advisory exposures found (silent security hardening)

Upstream fixed these without an advisory. Each was read in the fork.

| Item | Fork evidence | Risk | Priority |
|------|---------------|------|----------|
| #1828 `*` crosses `/` in endpoint path patterns | `crates/nono-proxy/src/config.rs:1170,1314,1364` use `Glob::new` without `literal_separator(true)`; docs at `:1045` claim "`*` matches exactly one path segment" | rule `/projects/*/merge_requests` matches `/projects/1/2/merge_requests`; policy over-permit versus documented contract | P0 with GHSA-8r33 (same sites) |
| #1675 allowlist after DNS | `crates/nono-proxy/src/filter.rs:92-106` resolves first | DNS lookups for disallowed names leak data via DNS (exfil channel) and can be slow-walked | P1 |
| #1676 host normalization | `crates/nono/src/net_filter.rs:225` lowercases only; trailing-dot FQDN and punycode forms bypass `with_denied_hosts`/metadata hostnames. Mitigated for IP targets by the resolved-IP link-local check (`:247`) | SSRF to cloud metadata via name variants; deny-domain bypass | P1 |
| #1709 `host:port` deny under wildcard allow | `check_host` has no port parameter (`net_filter.rs:224`) | port-qualified deny entries unenforceable | P1 |
| #1896 pack `..` | `crates/nono-cli/src/package.rs:302-325` | `nono pull ../..` resolves the install dir outside the package store; later writes/removes outside it | P1 |
| #1862 silent dir-size errors | `crates/nono-cli/src/audit_session.rs:342-350` | retention/size accounting under-counts silently; symlink cycles | P2 |
| #1860 inverted port range | `crates/nono/src/capability.rs:1165,1349` check `start == 0` only | an inverted range is accepted and expands to nothing; on Windows it reaches the `FWP_MATCH_RANGE` emitter, which must fail secure rather than emit an ill-formed range | P2 |
| #1493 undo walker follows symlinks | `[idx]` `WalkResult` absent | snapshot could traverse a link out of the tracked root; Windows junctions need the same rule | P2 |
| Dependencies | `#1581` RUSTSEC-2026-0221 (event-listener), `#1544` aws-lc-rs | known advisories | P1 (`cargo audit` + `cargo update`) |

Priority summary: P0 = GHSA-8r33 + #1828 (one plan). P1 = GHSA-6542, GHSA-q7m6 (macOS), #1675, #1676, #1709,
#1896, dependency refresh. P2 = GHSA-222m, GHSA-7cwr, #1862, #1860, #1493.

---

# Section 3: Proposed UPST13 Roadmap (v3.8 candidate)

PROPOSAL ONLY. Not applied to ROADMAP.md or REQUIREMENTS.md (v3.5 and v3.7 are both open; parallel-milestone
hazard; `phases.clear` must not run). Numbering assumes v3.7 ends at Phase 120, so UPST13 would be Phases
121-127 under a milestone provisionally named v3.8. Operator decides numbering and timing (Section 7).

Ordering interactions:
- Phase 120 (ADR-116 Pole B execution) is independent of every phase below; no tool-sandbox PR is absorbed.
  Phase 120 inherits one acceptance note from GHSA-wjv5 (Section 2): a self-copy shim, if ever built, must refuse
  rather than fall through.
- v3.5 (Azure signing, v0.66.1 tag push) is paused on an operator gate. UPST13 touches no release plumbing until
  Phase 127, so the two do not collide. Release leapfrog rule from project memory: the next fork tag must be
  PAST upstream's highest (v0.80.0), so Phase 127 owns that decision.
- Every phase carries the project gates: `make ci` (note: `make` is not installed on this host; run the
  underlying `cargo fmt --check` + clippy + tests), `cargo clippy --workspace --all-targets -- -D warnings
  -D clippy::unwrap_used`, and for any cfg-gated Unix file the two cross-target clippy runs from
  `.planning/templates/cross-target-verify-checklist.md`. Test selectors must use the real package names
  `nono-sandbox` / `nono-sandbox-cli` and each run must report at least one test executed (a wrong selector
  passes with 0 tests). Every security fix needs a perturbation proof: a test that fails on current fork code.

## Phase 121: Proxy path-policy and pack-trust fail-closed (P0)

- Goal: an agent cannot reach credential-injected upstream paths outside its endpoint rules by path tricks, and
  an installed pack cannot skip signer verification.
- Includes: GHSA-8r33 (`61cd22bf` + the `normalize_path` hunk of `0905d0d9`), #1828, GHSA-6542 (`fb450213`).
  Deliverable also includes the 12-commit Uncovered-Window disposition table (Section 2.B) as an audit artifact.
- Windows notes: all shared code, Windows is fully exposed; no adaptation needed except test harness.
- Depends on: nothing. Size: S-M (about 3 plans).
- Success criteria: (1) `/x/public/../secrets`, `/x/public/..;a=1/secrets`, `%2e%2e`, `\`, NUL and
  double-encoding are denied with a 403 across BOTH `CompiledEndpointRules::is_allowed` and
  `CompiledEndpointPolicy::evaluate`, proven by tests that fail on the pre-change fork; (2) `*` never crosses
  `/` while `**` still does; (3) a bundle entry with a missing `installed_path` fails `verify_stored_bundles`;
  (4) the 12-commit table exists with a disposition per commit; (5) gates green.

## Phase 122: Network filter and credential-route hardening (P1)

- Goal: egress decisions are made on normalized names before any DNS, port-qualified denies work, and proxy flag
  combinations that silently weaken the fence are rejected.
- Includes: #1675, #1676 (adds `idna`; package-install gate applies, see below), #1709, #1860 (WFP range emitter
  must fail secure on inverted/zero-end ranges), #1497, #1392, #1428, #1789, #1913, #1976, #1682/#1766, #1686,
  #1606 (own capability-state read, only if Windows needs it), dependency refresh with `cargo audit` (RUSTSEC-2026-0221,
  aws-lc-rs, rustls, h2, quinn-proto; `sigstore-sign 0.14` reviewed separately).
- Windows notes: net_filter and nono-proxy are the Windows egress path; #1860 touches the FWP_MATCH_RANGE emitter
  in `crates/nono-cli/src/bin/nono-wfp-service.rs`. Note the dependency rule: if `idna` or any bump cannot be
  resolved, STOP and verify the package name (do not substitute).
- Depends on: Phase 121 (same files). Size: M-L (about 5 plans).
- Success criteria: trailing-dot and punycode forms of a denied host and of the metadata hostnames are denied;
  `lookup_host` is not reached for a disallowed name (test with a resolver that records calls); a `host:port` deny
  wins under a wildcard allow; inverted port range returns an error at build time on every platform; `cargo audit`
  clean.

## Phase 123: Pack, profile, snapshot, and audit integrity (P1/P2)

- Goal: path-shaped and parse-shaped inputs fail closed, and audit/approval ordering guarantees hold.
- Includes: #1896, #1862, #1493, #1596 (exit-code wiring), #2010 (audit before act), #1603 (golden vectors incl.
  fork-added variants), #1533, #1536, #1571, #1607, #1931, #1804, #1819, #1508, #1917, #1692, #1702, #1703, #1749,
  #1801.
- Windows notes: #1493 and #1536 need junction/reparse-point handling, not only symlinks; #1749 needs a Windows
  variable form decision; #1917 extends the existing scrub policy rather than duplicating it.
- Depends on: none hard. Size: M-L (about 5 plans).
- Success criteria: `nono pull ../..` rejected and install dir proven inside the store; `calculate_dir_size`
  returns an error (or counted-unreadable) rather than a silently low number; snapshot walk does not leave the
  tracked root through a link; a failed ledger append yields a distinct non-zero finalization exit code; golden
  vectors fail if any `AuditEventPayload` variant (including `PolicyOverrideApplied`) changes shape.

## Phase 124: Unix-tier security parity (cross-target gated)

- Goal: Linux and macOS tiers close the advisories and Seatbelt/seccomp gaps that Windows does not have.
- Includes: GHSA-222m and GHSA-7cwr (`1a089f84`), GHSA-q7m6 (`301d2c20` + `d34f7a28` together), #1539, #1590,
  #1636, #1631, #2042. Optional: #1637, #1657 (macOS atomic temp files), #1876 (macOS DNS opt-out; touches
  `bindings/c`, so rebuild nono-py and nono-ts with `maturin build` / `napi build` to catch struct drift).
- Windows notes: none run on Windows; the work is the cross-target proof. CLAUDE.md MUST: `cross clippy --workspace
  --target x86_64-unknown-linux-gnu ...` and `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin ...`.
- Depends on: none (can run parallel to 122/123). Size: M-L.
- Success criteria: a macOS integration test connects to a socket under a denied directory and is refused; an
  `@git:hooks-path` value from an agent-writable origin is dropped; both cross clippy gates pass.

## Phase 125: Supervisor approval, prompts, and diagnostics on Windows (ADAPT)

- Goal: capability-approval prompts are robust against accidental confirmation and lost output, and denial
  guidance never steers users to over-broad grants.
- Includes: #1677, #2033 (approval-id uniqueness), #1254, #1527, #2047, #1992, #1816, #1941, #1541, `why` bundle
  (#1554, #1556, #1638, #1751), type-ahead guards (#1852, #1863, consent prompt).
- Windows notes: ConPTY handoff for #1254/#1527 (`pty_proxy_windows.rs`); Termios guards need a Windows console
  mode analogue; denial rendering stays CLI-side per ADR-86 D-02 and bridges to `diagnostic_code()`/`remediation()`.
- Depends on: Phase 123 (audit ordering). Size: M-L.
- Success criteria: queued keystrokes before a prompt armed cannot confirm it; approval ids are unique under
  concurrency; grant suggestions never propose `%USERPROFILE%`/home roots.

## Phase 126: Path-semantics adaptations (L, optional/last feature phase)

- Goal: profile path features behave correctly under Windows path rules.
- Includes: #1580 (glob in filesystem fields), #1776 (multi-hop link resolution as reparse chains), #1807,
  #1521 (non-UTF-8 args as `OsString`), #1564 (`PWD`/cwd), and a spike for #2019 (does a file grant defeat
  `filesystem.deny` on Windows?).
- Depends on: Phase 123. Size: L. Treat #1580 as its own research item: case folding, `\\?\`, 8.3 names,
  ADS, drive roots (the NEP-0005 Path-handling list is the checklist).
- Success criteria: glob deny cannot be evaded by case, short names, or junction hops; the #2019 spike returns a
  yes/no with a failing test if yes.

## Phase 127: NEP alignment and release cut

- Goal: record the fork's stance on NEP-0001 breaking removals, stage NEP-0005 input, and cut the leapfrog tag.
- Includes: Section 5 decisions executed (remove deprecated surfaces only where no Windows back-compat alias is
  broken); NEP-0005 comparison document for the operator (outward posting is separate and operator-gated);
  `SECURITY.md` boundary wording check against Phase 119; version/leapfrog decision.
- Success criteria: alias inventory test updated to the chosen surface; release preflight green.

### Roadmap coverage check

- Every ABSORB/ADAPT row in Section 1 appears in a phase: 1.A rows to 121/122/125; 1.B rows to 122/123/126/127;
  1.C rows to 121 (#1443 slice), 123, 124, 125, 126; 1.D rows to 123/125/126. GHSAs: 8r33 and 6542 to 121;
  222m, 7cwr, q7m6 to 124. Uncovered-Window table to 121; its ABSORB members (#1428, #1392, #1497) to 122, #1254
  to 125. Result: no orphan ABSORB/ADAPT row.
- Every PR named in a phase exists in the Section 1 ledger or Section 2 table. #1606 is mentioned only in the 1.G
  residual note and in Phase 122; it is conditional on Windows need.
- Rows with DEFER/SKIP/FORK-NATIVE are intentionally absent from phases (Section 6).

---

# Section 4: NEP-0005 Strategic Analysis (Windows enforcement backend)

Source: `git show v0.80.0:neps/0005-windows-enforcement-backend.md` (status draft, author lukehinds, created
2026-09-29, 381 lines). Merged upstream in #2032.

## 4.1 What NEP-0005 proposes

A network-first Windows backend: WFP persistent, machine-wide, SID-keyed block filter plus a loopback permit
range to the proxy, keyed on a dedicated local user's SID (the `srt-win` model); Phase 2 FS/process confinement
prefers AppContainer + capability SIDs with a restricted-token/dedicated-user/NTFS-ACL fallback; Option A privilege
model (one-time elevated install, unprivileged runs, fail secure if the fence is absent).

## 4.2 Mapping to what the fork has already shipped

| NEP-0005 element | Fork evidence | Relationship |
|------------------|---------------|--------------|
| AppContainer as primary FS/process mechanism | `CreateAppContainerProfile` handling at `crates/nono/src/sandbox/windows.rs:830`; per-run AppContainer (project memory: derive-only SID fails, must register) | CONVERGES: same primary mechanism, and the fork has answered NEP Open Question 1 empirically |
| Fallback: restricted token + dedicated user | `CreateRestrictedToken(WRITE_RESTRICTED ...)` at `crates/nono/src/supervisor/socket_windows.rs:63`; Low-IL primary-token broker `crates/nono-shell-broker/` for CLR hosts | CONVERGES in structure (fallback only where AppContainer cannot express a need); DIVERGES on mechanism: no standing account, uses integrity-level/primary-token arm |
| WFP SID-keyed block at ALE connect layers | `nono-wfp-service` real `FwpmFilterAdd0` (`crates/nono-cli/src/bin/nono-wfp-service.rs`); receipts record `ALE_USER_ID` allow-filter egress (`crates/nono/src/receipt.rs:107-108`) | CONVERGES on kernel-enforced SID-keyed fence; DIVERGES on the key: fork keys on the per-run AppContainer PACKAGE SID, not a user SID |
| Persistent machine-wide filters, one-time admin install (Option A) | No `FWPM_FILTER_FLAG_PERSISTENT` hit in `bin/`; filters are installed by the elevated service per session; startup sweep + uninstall purge at `nono-wfp-service.rs:221` | DIVERGES: fork is a standing privileged helper mediating per-session filters (the alternative the NEP names but does not choose), which gives exact-port pinning |
| Loopback permit range (srt-win, ~10 ports) | Fork emits exact-port and `FWP_MATCH_RANGE` ranges as policy requires (`crates/nono/src/capability.rs:870` documents native range expression) | Answers Open Question 2: exact ports achievable with a service-mediated model, at the cost of a persistent service |
| Fail secure, never run unconfined | `proj/SPEC-windows-fail-direction-contract.md`; `dangerous_force_wfp_ready` is a named dark gate (`crates/nono-cli/src/cli.rs:2243`) | CONVERGES; fork has a written contract and an explicit override flag naming the danger |
| Behavioral readiness probe, not "no error means fenced" | P117/P118 self-attestation and enforcement receipts (ADR-119 decision log; `receipt.rs`) | CONVERGES; fork's receipts go beyond what the NEP specifies |
| Uninstall/repair idempotent, stale install reports not-protected | startup sweep and purge (`nono-wfp-service.rs:221`) | Answers Open Question 3 (partially; stale-reports-unprotected is the receipt/attestation layer) |
| Windows CI gate | `.github/workflows/ci.yml:163` `windows-build` on `windows-latest` running `scripts/windows-test-harness.ps1` | Answers Open Question 4 |
| Capability mapping fidelity, fail secure on inexpressible capabilities | fail-direction contract; `exec_strategy_windows/`; ADR-86 D-02 carve-out for denial rendering | Answers Open Question 5 in practice; NEP lacks a catalogue |
| `nono-proxy` Windows deltas | nono-proxy compiled and used on Windows (reverse proxy, filter); `idna`/DNS paths shared | Answers Open Question 6 (no Unix-only assumption found in the paths read) |
| PPL | ADR-119 section 2 PPL ruling (measured live) | NEP does not discuss PPL; fork has a ruling |

## 4.3 Where the fork answers the NEP's open questions

All six open questions have a fork answer or partial answer (table above): AppContainer holds up (Q1), exact
ports are possible with a service (Q2), uninstall/purge exists (Q3), Windows CI exists (Q4), fail-direction
contract (Q5), proxy runs on Windows (Q6).

## 4.4 Where the fork diverges, and what upstream's design suggests

- Divergences that matter for the NEP's "no daemon, no persistent state" claim: the fork has `nono-wfp-service`
  and `nono-agentd`. The NEP's own text concedes Windows is a "different operational and trust model".
- Package-SID vs user-SID keying: the NEP argues user-SID keying defeats surrogate-spawn (schtasks, parent
  reparenting, BITS, COM). The fork's package-SID is inherited by AppContainer descendants but a surrogate
  spawned by a Windows service outside the job/AppContainer would not carry it. Action: add a surrogate-spawn
  test matrix (schtasks, BITS, COM "Interactive User", PROC_THREAD_ATTRIBUTE_PARENT_PROCESS) to the fork's
  Windows UAT. This is the single most useful idea in the NEP for the fork.
- NEP Path-handling list (junctions, 8.3, ADS, UNC, `\\?\`, drive-relative, case) is a ready checklist for
  Phase 126 and for auditing the fork's canonicalization.
- Filters should be identifiable and removable (tags/providerData must carry no credentials): audit the fork's
  filter naming and `providerData` against this.

## 4.5 Strategic options (listed, NOT performed)

1. Contribute fork evidence to NEP-0005 as an experience report (AppContainer + package-SID + service-mediated
   exact-port WFP + receipts). Outward action; operator-gated; no `gh` write was performed.
2. Offer the fork's fail-direction contract and receipts as reference material. Same gate.
3. Do nothing outward; adopt the surrogate-spawn matrix and path checklist locally. Lowest risk, recommended
   as the default regardless of 1 and 2.
4. Align naming only (fail-secure terms, "fence" vocabulary) in fork docs so a future reader can map both.

Merge remains impossible by operator premise; these are influence/alignment options.

**Update 2026-10-14 (operator-approved):** Options 1 and 2 were PERFORMED as a single upstream issue,
[nolabs-ai/nono#2125](https://github.com/nolabs-ai/nono/issues/2125) ("NEP-0005 feedback: field notes from a Windows fork
running AppContainer + WFP"). Operator choices: new issue (backlinks #2032/#2000); the Low-IL PTY arm's WFP waiver
WAS disclosed; references limited to the three docs already public at origin `29557a93` (ADR-119 and
`security-boundary.mdx` NOT linked, their 43 commits are unpushed). Deliberately NOT disclosed: GHSA-8r33 fork exposure
(unfixed) and the unmeasured surrogate-spawn status (framed as a matrix being adopted). Option 3 still applies.

## 4.6 Effect on standing decisions

- ADR-65 (no minifilter, per-file read policy not claimed): reinforced. NEP-0005 explicitly disclaims per-path
  FS parity on Windows and lists no kernel driver.
- ADR-116 Pole B: unaffected by NEP-0005. Note NEP-0002 ("Tool Sandbox invocation-scoped filesystem approvals")
  extends the tool-sandbox model Pole B declined; it is a reason to re-read ADR-116 Consequences if NEP-0002 is
  ratified, not a trigger now.

---

# Section 5: NEP-0001 Breaking-Change Impact (1.0.0 tech-debt cleanup)

Source: `neps/0001-1-0-0-tech-debt-cleanup.md` at v0.80.0. Executed upstream by #1826 (v0.77.0), #1871
(v0.78.0), #1973 (v0.79.0), #1543 (v0.71.0).

| Removal | Upstream PR | Fork state (evidence) | Fork stance |
|---------|-------------|-----------------------|-------------|
| `deprecated_schema.rs` (legacy `security`/`legacy_policy`, `--override-deny`) | #1826 | present: `crates/nono-cli/src/deprecated_schema.rs`; `serde(alias="override_deny")` at `profile/mod.rs:672,922` | KEEP until fork profile corpus (packs, HKLM policy templates) is checked; then FOLLOW |
| `deprecated_policy.rs` (`nono policy` alias for `nono profile`) | #1826 | present | FOLLOW (low risk) once docs are updated |
| `command_blocking_deprecation.rs` | #1826 | present | FOLLOW; it is documented as bypassable; verify no Windows gate depends on it |
| 18 `remove_by="indefinite"` aliases (`allow_domain`, `credentials`, `open_port`, `upstream_proxy`, `upstream_bypass`, `env_credentials`, `rollback`, `--allow-net`/`--block-net`, `--suppress-save-prompt`, `instruction_patterns`, `command_args`) | #1826 | present: `profile/mod.rs:1878,1909,1918,1950,1955`; `nono/src/trust/types.rs:78` `instruction_patterns`; `--block-net` still in user-facing examples (`cli.rs:172,209,227`) | DIVERGE selectively: keep any alias used by fork-only Windows profiles, HKLM policy, or docs shipped in the MSI; FOLLOW the rest. Needs an inventory by grep of `crates/nono-cli/data/`, `scripts/build-windows-msi.ps1`, and enterprise policy templates |
| `--bypass-protection`, `--credential` (`remove_by="v1.0.0"`) | #1826 | `--bypass-protection` referenced at `capability_ext.rs:1175` | FOLLOW after alias inventory |
| `legacy_cleanup.rs` | #1973 | ABSENT in fork (no such file) | already clean; nothing to do |
| `nono learn` | #1543 | PRESENT with Windows variant `learn_windows.rs` | DIVERGE (keep; fork-native) |
| `DANGEROUS_ENV_VAR_NAMES` out of library | NEP-0001 core item 2 | `crates/nono/src/keystore.rs:197` in library | FOLLOW later; Library/CLI boundary item, pairs with ADR-86 |
| `UnixSocketCapState.mode` typing | NEP-0001 core item 4 | `crates/nono/src/state.rs:19` | FOLLOW at the same time (S) |

Fork back-compat alias note: the `platform_overrides` mechanism (Phase 110) is a different thing from the
deprecated aliases: it is a live feature (`crates/nono-cli/src/profile/mod.rs:977,2571`; `policy.rs:225-228`),
and NEP-0001 does not remove it. No conflict found.

Risk: #1826 is 54 files, 3,117 deletions (incl. 824-line `deprecated_schema.rs`, 78-line `deprecated_policy.rs`, and fixtures); a cherry-pick will conflict with every
fork-edited profile/cli file. Recommend executing the removal as a fork-authored change driven by the alias
inventory, not as an absorb. NEPs 0002/0003/0004 relevance (one line each): NEP-0002 tool-sandbox
invocation-scoped approvals (tied to ADR-116, defer); NEP-0003 macOS keychain authorization in the CLI (macOS only,
no Windows action; relates to #2019/#2093); NEP-0004 opt-in Linux namespace isolation (Linux only, no action).

---

# Section 6: Not Incorporating

| Item | Reason |
|------|--------|
| All tool-sandbox PRs (about 22 across 1.E and scattered rows: #1475, #1452, #1464, #1453, #1467, #1492, #1440, #1650, #1780, #1981, #2002, #2024, #1364, #2105, #1737, #1641, #1469, #1489, #1849, #1683) | ADR-116 Pole B ratified; subsystem absent by decision. Revisit only in Phase 120 / after NEP-0002 |
| GHSA-wjv5 fix | Subsystem absent |
| TLS-intercept PRs (#1585, #1672, #1674, #2068, #1589, #1673, #1617 and #1443 other than the path slice) | No `tls_intercept` or `forward.rs` in fork (ADR-113/114 boundary; `cli.rs:2361`) |
| Remote sessions (#1656, #2022, #1477) | FORK-NATIVE-EQUIVALENT: `nono-agentd` persistent multi-tenant daemon |
| Unix-only kernel features (#1639 peer-UID, #1902, #1825, #1942, #1654, #1762, #1448, #1722, #1455, #1525, #1802, #1750) | Not applicable to Windows; Windows uses DACL-gated pipes (`socket_windows.rs`) |
| Platform policy data (#1738, #1764, #1769, #1806, #1953, #1990, #1991, #2013, #2005) | Linux/macOS data files |
| Claude config redirects (#1547, #1820, #1837, #2085) | DEFER: Windows Claude path model differs |
| #1538 platform enrollment/audit delivery | DEFER: operator decision (new outward delivery surface) |
| #1879 signed approval webhooks | DEFER: large new network surface; after #1677 |
| #1687 chunked bodies, #1474 SOCKS env, #1222 open-url save | DEFER: low value or needs read |
| #1582 removing openclaw/swival profiles | Fork curates its own profile set |
| Nix (#1784, #1823, #1936, #2028), AUR (#1979), COPR/musl/notarization CI | Distribution not in the fork's channel set |
| CI-only, README, docs-only, release-cut commits | Grouped in 1.F |
| `nono learn` removal (#1543) | Fork keeps learn (Windows variant exists) |

---

# Section 7: Open Operator Decisions

1. UPST13 milestone: approve the 7-phase proposal, its numbering (v3.8, Phases 121-127), and whether it starts
   before v3.5's tag-push gate resolves. Recommend Phase 121 first regardless (P0 HIGH GHSA).
2. Fast-path for GHSA-8r33: it is HIGH and exploitable on every tier today. Consider a quick-task fix ahead of
   the milestone rather than waiting for phase planning.
3. Uncovered-Window Finding (12 commits): confirm Phase 121 carries the disposition table, and that #1538
   (platform enrollment, CR-02 audit.rs) is an operator-level call, not an executor call.
4. NEP-0005: choose among options 1-4 in 4.5. Outward posting (NEP comment or PR to nolabs-ai/nono) was NOT
   done and needs explicit authorization.
5. NEP-0001: approve "follow selectively, fork-authored" for alias removals, pending the alias inventory.
6. `idna` (and any other new dependency) approval for #1676; sigstore-sign 0.14 bump review.
7. Release leapfrog: fork tag must pass upstream v0.80.0; decide when the next fork tag is cut relative to UPST13.

## Section 7 resolutions (operator, 2026-10-15)

1. **APPROVED, start now.** v3.8 = Phases 121-127 as proposed; v3.8 opens without waiting on v3.5 or Phase 120.
   Phase 121 is trimmed: GHSA-8r33 + #1828 already shipped (quick 261014-lgu/-mrh), so 121 = GHSA-6542 +
   the 12-commit disposition table + regression coverage of the 261014 proxy fixes. Three milestones are now
   open (v3.5, v3.7, v3.8): append-only edits to REQUIREMENTS/ROADMAP, hand-edit STATE.md, no SDK STATE writers.
2. **DONE** (fast-path quick tasks 261014-lgu, -mrh).
3. **Phase 121 owns the 12-commit table. #1538 = DEFER (operator)**: no remote audit-delivery surface in v3.8.
   #1525 = SKIP on Windows (Linux-only; Phase 124 only if Linux parity needs it).
4. **DONE** (#2125, options 1+2; option 3 adopted locally).
5. **Follow selectively, fork-authored, in Phase 127**, gated on the alias inventory; keep aliases used by
   Windows profiles / HKLM policy / MSI docs; keep `nono learn`.
6. **`idna` APPROVED** as a direct dep for #1676 (already in Cargo.lock at 1.1.0 via `url`). **sigstore gets its own
   plan in Phase 122.** Correction to this review: the fork is at sigstore **0.8.0**, not 0.11, so the bump is
   0.8 -> 0.14. Read the API diff against `crates/nono/src/trust/` first, rebuild nono-py, `cargo audit`. Fall back
   to the newest clean version if 0.14 breaks the attestation format.
7. **v0.66.1 RETIRED (never pushed).** It predates the GHSA-8r33 / `#` / `//..` fixes. v3.5 go-live (signing, MSI,
   UAT) becomes the vehicle for **v0.81.0, cut at Phase 127**. Still gated on the Azure Trusted Signing repair
   (403 since 2026-07-29), which can proceed in parallel.
