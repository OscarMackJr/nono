---
phase: 122
slug: network-filter-credential-route-hardening
status: verified
threats_open: 0
asvs_level: 1
created: 2026-10-17
---

# Phase 122 — Security

> Per-phase security contract: threat register, accepted risks, and audit trail.

Audit state: B. The registers were written into the PLAN `<threat_model>` blocks at plan time (14 plans, 68 threats). Every mitigation below was checked in the CURRENT tree at `b90ac817`, after the post-review fixes (CR-01, WR-01..WR-05). SUMMARY self-checks were not counted as evidence.

Wording rule: this file describes fork behaviour only. It names no advisory identifiers for the open upstream disclosure and makes no claims about whether upstream is affected.

---

## Trust Boundaries

| Boundary | Description | Data Crossing |
|----------|-------------|---------------|
| crates.io -> Cargo.lock (nono, nono-py) | Third-party crate versions enter the build | Supply-chain code |
| caller / FFI / bindings -> `CapabilitySet` port-range builders | Untrusted port-range numbers | Port numbers |
| older client -> WFP service IPC | Ranges that skipped capability validation reach the FWP_RANGE0 emitter | Port numbers |
| sandboxed child -> proxy CONNECT / reverse host | Attacker-chosen host string (case, dots, IDN, control chars, numeric and mapped IP forms) and port | Hostname, port |
| proxy -> system resolver | Outbound DNS query, a possible exfiltration channel | Canonical hostname |
| proxy -> enterprise upstream proxy (external.rs) | The upstream proxy resolves the name, not nono | Canonical hostname |
| config / profile / CLI / HKLM / pack -> HostFilter, ProxyConfig | Operator- or pack-authored allow, deny, no_proxy, upstream_bypass, routes and rate limits | Policy strings |
| bindings / agent daemon -> `nono_proxy::server::start` | ProxyConfig supplied without the CLI | Policy strings |
| token endpoint response -> proxy | Untrusted HTTP framing and body size | OAuth2 tokens (secret) |
| bundle bytes (packs, overrides, attestations) -> sigstore verifier | Untrusted signed artifacts | Signatures, certificates |
| Sigstore public-good TUF root -> embedded trust anchor | Root shipped inside the crate | Trust anchor |
| public repository docs (.planning/) | Wording is an information boundary | Advisory detail |

---

## Threat Register

| Threat ID | Category | Component | Disposition | Mitigation (evidence in current tree) | Status |
|-----------|----------|-----------|-------------|---------------------------------------|--------|
| T-122-01-01 | Tampering | Cargo.lock bumps | mitigate | Targeted bumps only. The lock diff STOP fired on two new names (pkg-config 0.3.34, rand_pcg 0.10.2), and the operator approved both (122-01-SUMMARY "Package-legitimacy gate"). No Cargo.toml edits in plan 01. | closed |
| T-122-01-02 | Elevation of privilege | unpatched rustls / quinn-proto | mitigate | Cargo.lock: rustls 0.23.46, rustls-webpki 0.103.15, quinn-proto 0.11.19, aws-lc-rs 1.18.2. `cargo audit` re-run by the auditor on 2026-10-17: exit 0, 0 vulnerabilities, 5 allowed unmaintained warnings. | closed |
| T-122-01-03 | Repudiation | silently ignored advisories | mitigate | `.cargo/audit.toml`: `ignore = []`, and the header requires operator sign-off with advisory id, reachability and revisit trigger (D-21). | closed |
| T-122-01-SC | Tampering | package-manager installs | mitigate | Both new names were halted and approved by a human (122-01-SUMMARY). No new direct dependencies were added. | closed |
| T-122-02-01 | Tampering | capability.rs range builders | mitigate | `crates/nono/src/capability.rs:1165` `allow_localhost_port_range` and `:1361` `add_localhost_port_range` reject `end == 0` ("ending at 0") and `end < start` ("inverted") with separate messages. Tests `test_localhost_port_range_*`: 6 passed (auditor run). | closed |
| T-122-02-02 | Tampering | FWP_RANGE0 emitter | mitigate | `nono-wfp-service.rs:1246` `validate_wfp_port_range`. It is called before the only `range = FWP_RANGE0 {` construction (`:1599`, `:1604`) and at `:1304` / `:1359`. `build_policy_filter_specs` returns `Result`; `install_wfp_policy_filters` uses `?` (`:1735`) before `commit()`. `WfpTransaction::drop` aborts an uncommitted transaction (`:1108-1117`). The `port_range` tests passed 8/8 (auditor run). | closed |
| T-122-02-03 | Denial of service | ill-formed WFP filter silently skipped | mitigate | The refusal propagates with `?` and the install fails; nothing is skipped (same code as T-122-02-02). Pinned by the source-scan tests `port_range_install_propagates_refusal_with_question_mark` and `port_range_emitter_arm_calls_validator_before_building_range`. Residual: these are structural tests, because unit tests have no live WFP engine. | closed |
| T-122-02-04 | Information disclosure | error text | accept | See AR-01. | closed |
| T-122-03-01 | Tampering | name-variant bypass of deny / metadata list | mitigate | `net_filter.rs:196` `normalize_host` handles UTS-46, one trailing dot, numeric IPv4 via `url::Host::parse`, and `[v6]`. After CR-01, `canonical_ip` is applied to every IP result (`:212`, `:232`), so IPv4-mapped IPv6 spellings collapse to IPv4. Entries go through the same normalizer (`parse_host_pattern`, `:354`). Tests include `check_name_denies_ipv4_mapped_variant_of_denied_ip_in_all_modes` (net_filter 55 passed, auditor run). | closed |
| T-122-03-02 | Spoofing | differential parsing (match canonical, resolve raw) | mitigate | `HostFilter::check_host` forwards the canonical name (`net_filter.rs:571-579`). The proxy's `name_gate` returns the canonical name and only that name is resolved (`nono-proxy/src/filter.rs:116-124`). | closed |
| T-122-03-03 | Elevation of privilege | NUL / space accepted by plain idna | mitigate | Explicit `is_control() \|\| is_whitespace()` rejection before IDNA (`net_filter.rs:200`), plus `AsciiDenyList::URL` (`:219`). Pinned by `normalize_host_reject_classes_are_literal`. | closed |
| T-122-03-04 | Information disclosure | audit text echoing a raw malformed host | mitigate | `FilterResult::DenyMalformed { class: &'static str }`; `reason()` prints the class label only (`net_filter.rs:44-47`, `:80-81`). | closed |
| T-122-03-05 | Elevation of privilege | allow-all mode skipping deny / metadata | mitigate | `check_name` evaluates metadata, deny hosts, deny suffixes and port-scoped denies BEFORE the empty-allowlist branch (`net_filter.rs:611-651`). | closed |
| T-122-03-SC | Tampering | new direct dependency idna | accept | See AR-02. | closed |
| T-122-04-01 | Information disclosure | `lookup_host` of a denied or disallowed name | mitigate | `ProxyFilter::check_host_with_resolver` runs `name_gate` first (`filter.rs:116-119`). The only `lookup_host` call is the default resolver closure (`filter.rs:96`). External path: `external.rs:132` uses `check_name_only` (no resolver). Recording-resolver tests `denied_and_unnormalizable_names_never_reach_the_resolver` and `ipv4_mapped_variant_of_denied_ip_is_denied_before_resolver`. | closed |
| T-122-04-02 | Tampering | name-variant bypass of deny / metadata | mitigate | The canonical name is both matched and resolved. `config/host_regression.rs` has `core_filter_matches_literal_verdicts`, `proxy_filter_matches_literal_verdicts` and `three_consumers_agree_on_the_classification_rule` (proxy lib 476 passed, auditor run). | closed |
| T-122-04-03 | Tampering | validation / enforcement differential (no_proxy vs filter) | mitigate | `nono-proxy/src/config.rs:605` `normalize_no_proxy_label` delegates to `nono::net_filter::normalize_host`. `validate_no_proxy_host_pattern` uses it (`:514-517`). Metadata overlap uses the single `CLOUD_METADATA_HOSTS` (`:565`, `:572-575`). Agreement test `no_proxy_validators_agree_with_the_filters_on_unconfigured_rows`. | closed |
| T-122-04-04 | Elevation of privilege | allowed name with failed or empty resolution proceeding | mitigate | A lookup error maps to an empty Vec, and empty returns `DenyResolutionFailed` (`filter.rs:124-138`). Tests `resolution_error_on_an_allowed_name_is_denied_with_reason`, `empty_resolution_on_an_allowed_name_is_denied_with_reason`. | closed |
| T-122-04-05 | Spoofing | DNS rebinding between check and connect | mitigate | `resolved_addrs` is returned only on allow (`filter.rs:144-148`). Callers dial that set: connect.rs:97/110, server.rs:1229, reverse.rs:470/737/1090. `connect_upstream_tls` refuses an empty set (`reverse.rs:1891`). Test `connect_upstream_tls_with_no_resolved_addrs_never_dials`. | closed |
| T-122-04-06 | Denial of service | internal corporate names unresolvable locally on the external path | accept | See AR-03. | closed |
| T-122-04-07 | Information disclosure | reason text echoing the raw host | mitigate | `DenyMalformed` carries the class only. `DenyResolutionFailed` carries the CANONICAL host and the fixed text "resolution failed" (`net_filter.rs:83-84`). | closed |
| T-122-05-01 | Elevation of privilege | malformed deny entry silently dropped (fail-open) | mitigate | Only the `try_new`, `try_new_strict`, `try_with_denied_hosts` and `allow_all` constructors remain on `HostFilter` and `ProxyFilter`. The auditor's grep for `HostFilter::new(`, `new_strict(`, `ProxyFilter::new(` and `.with_denied_hosts(` across crates/, bindings/ and nono-py/src found no code call sites (stale doc comments only). `server::start` propagates with `?` (`server.rs:641-648`). | closed |
| T-122-05-02 | Elevation of privilege | host:port allow treated as bare host (widening) | mitigate | `parse_allow_entry` returns a fatal error on any port (`net_filter.rs:393-403`). `server::start` uses `try_new*?`. Test `start_rejects_host_port_allow_and_malformed_deny_entries`. | closed |
| T-122-05-03 | Elevation of privilege | wildcard allow overriding a port-scoped deny | mitigate | Deny, including port-scoped deny, is evaluated before any allow branch (`net_filter.rs:616-643`). After WR-02, a port-less check fails secure on port-scoped denies (`:631`). Tests `neth03_port_deny_beats_wildcard_allow_and_allow_all`, `wr02_port_less_composed_check_does_not_skip_port_scoped_denies`. | closed |
| T-122-05-04 | Tampering | `*evil.com` matching `notevil.com` | mitigate | `parse_host_pattern` accepts only a leading `*.` and rejects any other `*` (`net_filter.rs:365-377`). Suffixes are stored with a leading dot (`:370`). | closed |
| T-122-05-05 | Denial of service | CLI-generated host:port entries tripping the fatal rule | mitigate | Mitigation location changed after review (WR-01). `proxy_runtime.rs:454-482` reduces the endpoint-route upstream to its host with `url::Url`. Default-port upstreams are pushed as a bare host. A non-default port is now an intentional, named `ConfigParse` error instead of a silent widening. Tests `endpoint_route_upstream_default_port_reaches_allowlist_as_bare_host`, `endpoint_route_upstream_port_is_rejected_not_widened`. The loud failure for non-default ports is an operator-flagged product decision (122-REVIEW-FIX). | closed |
| T-122-05-06 | Information disclosure | error text | accept | See AR-04. | closed |
| T-122-06-01 | Elevation of privilege | host:port allow silently widened on a CLI surface | mitigate | `network_policy.rs:378` `expand_proxy_allow` and `:510` `validate_allow_domain_entries` use `parse_allow_entry` and never strip a port. `proxy_runtime::validate_user_domain_lists` (`:124`) is called from `prepare_proxy_launch_options` (`:153`), `proxy_command.rs:160` and `sandbox_prepare.rs:472`/`:585`. Profile load: `validate_profile_network_entries` at `profile/mod.rs:3274`, `:3380`, `:3448`. | closed |
| T-122-06-02 | Elevation of privilege | malformed entry swallowed by a caller | mitigate | Every caller listed above propagates with `?`. `why_runtime` deny expansion is fatal (`why_runtime.rs:17-26`). | closed |
| T-122-06-03 | Tampering | deny port stripped, so a port-scoped deny is over-applied or lost | mitigate | `expand_proxy_deny` (`network_policy.rs:401-413`) keeps the original entry string. `try_with_denied_hosts` stores `(host, port)` pairs (`net_filter.rs:525-540`). | closed |
| T-122-06-04 | Tampering | surfaces disagreeing on validity | mitigate | Single core grammar (`parse_allow_entry` / `parse_deny_entry`). Mirror-rule table tests in `network_policy.rs` tests (`:1502`, `:1534`). Profile `no_proxy` uses the proxy's own `validate_no_proxy_entry` (`profile/mod.rs:1793`). | closed |
| T-122-06-05 | Repudiation | stale "ports are ignored" guidance | mitigate | The auditor's grep of crates/ for `now ignores ports`, `collect_allow_domain_port_warnings` and `print_allow_domain_port_warnings` returned 0 hits. | closed |
| T-122-07-01 | Elevation of privilege | unverified pack contributing credential routes via `nono proxy` | mitigate | `proxy_command.rs:120-124` runs `verify_profile_packs(&loaded.packs, &loaded)?` right after `load_profile`, before `loaded.network` is read (`:125-140`). The `nono run` path calls it at `profile_runtime.rs:1036`. Test `proxy_profile_with_unverified_pack_is_refused`. | closed |
| T-122-07-02 | Tampering | profile-declared route bypassing load-time validation | mitigate | `validate_profile_custom_credentials` runs at all three loaders (`profile/mod.rs:3256`, `:3373`, `:3433`). Test `proxy_profile_route_is_load_validated`. | closed |
| T-122-07-03 | Elevation of privilege | block-net silently combined with an upstream proxy | mitigate | `proxy_runtime.rs:203-224` returns a hard `ConfigParse` error that names both sources, before `block_wins`. Four `*_is_hard_error` tests plus `assert_no_space_runs_d16` (WR-04). | closed |
| T-122-07-04 | Elevation of privilege | credential upstream auto-added to the allowlist (widening) | mitigate | Not ported. `network_policy::build_proxy_config` (`:318-353`) adds only resolved hosts, suffixes and `extra_hosts`, never route upstreams. Tests `credential_only_config_keeps_allow_all_filter`, `credential_route_upstream_is_not_added_to_active_allowlist`. | closed |
| T-122-07-05 | Information disclosure | error text | accept | See AR-05. | closed |
| T-122-08-01 | Denial of service | oversized or malformed chunked token body | mitigate | `oauth2.rs:277` `token_response_body` delegates to `reverse::decode_chunked_body` and checks `decoded.len() > MAX_TOKEN_RESPONSE` (`:312-322`). The raw cap is in `read_http_response` (`:427`). Both exchanges use the helper (`:265`, `:730`). The decoded-size check is unreachable behind the raw cap (accepted perturbation gap, row 2). | closed |
| T-122-08-02 | Information disclosure | token or body echoed in error text | mitigate | Fixed-class messages only (`oauth2.rs:278-327`); status errors print only the code. Test `chunked_malformed_and_truncated_token_responses_fail_without_echo`. | closed |
| T-122-08-03 | Repudiation | standalone proxy losing its audit trail | mitigate | `proxy_command.rs:276`, `:284` `drain_audit_events` are still present. The standalone proxy sets `audit_disabled: false` (`:225`), so the audit log stays on. #1766 SKIP is recorded in 122-NETH05-DISPOSITIONS.md. | closed |
| T-122-08-04 | Tampering | jwt-bearer token_url query dropped | mitigate | `path_with_query` is built from `parsed.query()` in both exchanges (`oauth2.rs:236`, `:703`). Test `jwt_bearer_token_url_query_reaches_the_wire`. | closed |
| T-122-09-01 | Denial of service | runaway request volume to a credentialed upstream | mitigate | `rate_limit.rs` uses a GCRA bucket with a bounded delay (`MAX_RATE_LIMIT_DELAY` 2 s) and otherwise denies. `reverse.rs:1752` `enforce_route_rate_limit` is called at all three handler sites (`:388`, `:709`, `:1062`) and answers 429 with `Retry-After`. Test `neth05_limited_route_beyond_burst_gets_429_without_upstream`. | closed |
| T-122-09-02 | Tampering | nonsensical limit config silently accepted | mitigate | `config.rs:178` `validate_route_rate_limits` rejects zero or over-cap rpm and burst, unknown routes, and (after WR-05) duplicate normalized keys (`:180-198`). It is called by `server::start` (`server.rs:586`). Tests `start_rejects_bad_route_rate_limits`, `rate_limits_duplicate_normalized_keys_rejected`. | closed |
| T-122-09-03 | Information disclosure | credential or phantom value in 429 reason or audit | mitigate | The reason is `rate limited: route '<id>'` and the body is a fixed JSON string (`reverse.rs:1765-1789`). There is a no-leak needle test (reverse.rs `:5806` block). | closed |
| T-122-09-04 | Elevation of privilege | limiter reorder breaking check_host-before-mint | mitigate | The limiter call precedes `ctx.filter.check_host(` in each handler. Source-scan test `reverse_handlers_rate_limit_after_gate_before_check_host` (`reverse.rs:6425`) asserts one helper call per handler, in order. | closed |
| T-122-09-05 | Denial of service | lock held across await, or arithmetic overflow in the bucket | mitigate | `std::sync::Mutex` is locked only inside the synchronous `acquire_at` (`rate_limit.rs:121-149`). `acquire` does not await while holding the lock. Arithmetic uses `checked_add`, `checked_mul`, `checked_div`, `saturating_*`, and the overflow path denies. Poison is recovered with `into_inner`. | closed |
| T-122-10-01 | Tampering | bad or absurd limit values from a profile | mitigate | `profile/mod.rs:1663` `validate_custom_credential_rate_limit` uses the proxy crate's `MAX_RATE_LIMIT_*`. It is reached from `validate_profile_custom_credentials` at all three loaders. `RawRouteRateLimit` is `deny_unknown_fields` (`rate_limit.rs:36-37`). The proxy re-validates at start. | closed |
| T-122-10-02 | Elevation of privilege | unverified pack contributing routes or limits | mitigate | The pack-trust gate runs before the mapping on both paths (`proxy_command.rs:124`, `profile_runtime.rs:1036`). The mapping is in `proxy_runtime.rs:435-444`. | closed |
| T-122-10-03 | Information disclosure | credential reference in error text | mitigate | Errors name `custom credential '<name>'` and the field only (`profile/mod.rs:1668-1677`). | closed |
| T-122-10-04 | Denial of service | bindings broken by type changes | mitigate | `RouteConfig` is unchanged; the limit is held on `CustomCredentialDef` / `ProxyConfig`. `cargo check` in nono-py exits 0, and nono-py was not edited by plan 10 (122-10-SUMMARY). | closed |
| T-122-11-01 | Information disclosure | planning docs revealing advisory details | mitigate | The auditor grepped `122-NETH05-DISPOSITIONS.md` and `122-RELEASE-NOTES-DRAFT.md` for `GHSA\|CVE-`: 0 hits. The phase directory contains only public RUSTSEC ids (in 01-PLAN, CONTEXT and RESEARCH), which are outside the plan-11 gate and are not disclosure-hold material. | closed |
| T-122-11-02 | Repudiation | dispositions without evidence | mitigate | Every row in 122-NETH05-DISPOSITIONS.md cites a file or symbol, the delivering plan and its commit. | closed |
| T-122-11-03 | Elevation of privilege | gate weakened to get green | mitigate | `git diff 387abf07..HEAD` on Makefile, .github, clippy and rustfmt config, Cross.toml and scripts: only `.cargo/audit.toml` changed (ignores removed, which is stricter) plus a sigstore pin in `scripts/regenerate-tuf-test-fixtures.sh`. No revert commits. Baseline failures were reproduced at base 387abf07. | closed |
| T-122-11-04 | Information disclosure | release notes revealing unfixed details | accept | See AR-06. | closed |
| T-122-12-01 | Information disclosure | private key leaking into the repo | mitigate | The auditor's grep for `PRIVATE KEY` under `crates/nono/tests/fixtures/sigstore-golden/` returned 0 hits. SOURCE records that the key was generated in memory and discarded, and only the SPKI is committed. | closed |
| T-122-12-02 | Spoofing | vacuous golden test that cannot fail | mitigate | `sigstore_golden.rs` has negative controls (`keyed_golden_negative_controls_fail`, `keyless_golden_negative_controls_fail`), and byte-flip perturbation rows turned the positive tests red. 5 passed (auditor run). Residual: the keyed artifact-flip sub-assertion only compares digests (review IN-03, not fixed). The signature-flip control is real. | closed |
| T-122-12-03 | Tampering | fixture provenance unclear | mitigate | `fixtures/sigstore-golden/SOURCE` records the stack versions, mint command, date, SPKI sha256 and the copy source with its Apache-2.0 license. | closed |
| T-122-12-SC | Tampering | package installs | accept | See AR-07. | closed |
| T-122-13-01 | Spoofing | weakened bundle verification after the bump | mitigate | All production policies are `VerificationPolicy::any_identity()` or `any_identity().require_issuer(..)` (package_cmd.rs:748, profile_runtime.rs:644, trust_cmd.rs:1063/1259, trust_intercept.rs:373, trust_scan.rs:577/1075). The grep for `skip_tlog\|skip_sct\|skip_*unsafe` in crates/, tools/ and nono-py/src found only a comment (`bundle.rs:445`). Test `bundle.rs:1182-1197` asserts that cert chain, SCT and tlog are on. | closed |
| T-122-13-02 | Tampering | non_exhaustive enum match falling to a permissive default | mitigate | The wildcard arm on `VerificationMaterialContent` returns `TrustVerification` "unsupported bundle verification material" (`bundle.rs:739-744`). `audit.rs:1365` wildcard on `SignatureContent` returns an error. Residual: the arm cannot be driven by any test at sigstore 0.15 (perturbation row 6, code inspection only). | closed |
| T-122-13-03 | Spoofing | keyed bundles verified without tlog by an implicit default change | mitigate | `verify_bundle_keyed` is kept with default tlog verification and no `skip_tlog_unsafe` (`bundle.rs:445`). Test `keyed_golden_bundle_rejected_by_verify_bundle_keyed_fail_closed` asserts the fail-closed "inclusion proof" rejection. The decision is recorded in 122-SIGSTORE-DECISION.md. | closed |
| T-122-13-04 | Repudiation | embedded TUF root silently changing | mitigate | 122-SIGSTORE-DECISION.md "Embedded TUF root" records v14 -> v15, the same 6 key ids and thresholds, and the v15 expiry on 2026-11-20. `setup_trust_root` passed 9 + 1 ignored. | closed |
| T-122-13-SC | Tampering | cargo installs (new transitive crates) | mitigate | New names are listed in the decision file (main lock: only `glob` 0.3.4). Human review in plan 14 approved glob 0.3.4 and linux-keyutils 0.2.5 on 2026-10-17. The auditor confirmed glob 0.3.4 in Cargo.lock and `cargo audit` exit 0. | closed |
| T-122-14-01 | Spoofing | signed-override verification weakened in nono-py | mitigate | nono-py commit 88978df changes `src/override.rs` only by API deltas (`from_spki_with_scheme` with an explicit P-256 scheme, `verify_prehashed(digest.as_slice())`). The digest is still a fixed `[u8; 32]`. Golden vector tests `golden_vector_*` cover a valid case, a flipped signature and a flipped digest. Bar (c) matches the baseline: pytest 163/4/2, override suites 15/11/16. | closed |
| T-122-14-02 | Tampering | suspicious new transitive crate | mitigate | Blocking human checkpoint with registry metadata (created date, downloads, repository) for glob and linux-keyutils, approved by the operator 2026-10-17 (122-SIGSTORE-DECISION.md "Lockfile review"). | closed |
| T-122-14-03 | Elevation of privilege | new advisory introduced by the lock churn | mitigate | Main workspace: `cargo audit` exit 0 (auditor re-run). nono-py: the 13 advisories are the identical set before and after the bump (HEAD~1 lock vs HEAD), so no new finding was introduced and the D-21 stop condition was not met. The 13 advisories are a standing exposure; see the operator notes. | closed |
| T-122-14-04 | Repudiation | undocumented fallback or version choice | mitigate | 122-SIGSTORE-DECISION.md "Decision and reason": 0.15.0 chosen as the D-27 first choice, results for bars (a), (b) and (c), "Fallback attempts: none". | closed |
| T-122-14-SC | Tampering | cargo installs | mitigate | Same blocking checkpoint as T-122-14-02. Neither name was auto-approved. | closed |

*Status: open · closed*
*Disposition: mitigate (implementation required) · accept (documented risk) · transfer (third-party)*

---

## Accepted Risks Log

| Risk ID | Threat Ref | Rationale | Accepted By | Date |
|---------|------------|-----------|-------------|------|
| AR-01 | T-122-02-04 | Port-range error messages contain only the two port numbers. No secrets are present (`capability.rs:1174`, `:1180`; `nono-wfp-service.rs:1248-1251`). | Plan 122-02 threat model (operator-approved plan) | 2026-10-16 |
| AR-02 | T-122-03-SC | `idna` is a new DIRECT dependency, but it was already in Cargo.lock at 1.1.0 via `url`, so no new crate enters the lock. Approved by CONTEXT D-01. Confirmed: Cargo.lock `idna` 1.1.0, `crates/nono/Cargo.toml:54` `idna = "1.1"`. | Operator (CONTEXT D-01, UPST13 review) | 2026-10-15 |
| AR-03 | T-122-04-06 | On the external enterprise-proxy path the name is gated only (`check_name_only`, no local DNS, no D-09 resolution-failure deny), because the enterprise proxy resolves the name. Denying names that are unresolvable locally would break internal corporate names. Recorded as CONTEXT D-24. Deny, metadata and allowlist still apply on this path. | Operator (CONTEXT D-24) | 2026-10-15 |
| AR-04 | T-122-05-06 | Grammar errors name the policy entry (`{:?}`) and a reason class. Entries are policy, not secrets. | Plan 122-05 threat model | 2026-10-16 |
| AR-05 | T-122-07-05 | The #1392 and pack-trust errors name flags, profile keys and pack ids only. No credential values appear. | Plan 122-07 threat model | 2026-10-16 |
| AR-06 | T-122-11-04 | Release notes describe fork behaviour changes only. The auditor's grep of 122-RELEASE-NOTES-DRAFT.md for `GHSA\|CVE-` returned 0 hits. | Plan 122-11 threat model | 2026-10-17 |
| AR-07 | T-122-12-SC | Plan 12 changed no packages. The keyless fixtures were copied unmodified from the already-vendored sigstore-verify / sigstore-trust-root 0.8.0 crates (Apache-2.0); provenance is in SOURCE. | Plan 122-12 threat model | 2026-10-17 |

---

## Unregistered Flags

All SUMMARY `## Threat Flags` sections say "None" or map to registered IDs. Code-review fixes added new surface that no PLAN threat covers. These are recorded as warnings, not blockers:

- **WR-03 `SandboxState.denied_domains`** (`crates/nono-cli/src/sandbox_state.rs:46`): the `NONO_CAP_FILE` JSON handed to the child now carries the expanded deny list (serde default, backward compatible). The data is policy, not secrets, and the child can already read the file. No threat ID maps to it.
- **WR-01 behaviour change**: a non-default port on an endpoint-scoped allow upstream is now a fatal load error (operator-flagged in 122-REVIEW-FIX). It is recorded under T-122-05-05.

## Residuals and operator notes (non-blocking)

- Review Info items left unfixed: IN-02 (on the non-UTF-8 error path, the decoded chunked token buffer is dropped without zeroizing), IN-03 (vacuous keyed artifact-flip sub-assertion), IN-04 (rate-limit audit reuses the `EndpointPolicy` category), IN-06 (`BypassMatcher` does not use the shared normalizer, and the `--upstream-bypass` CLI flag is not grammar-validated), IN-07 (`why_runtime` allowlist resolution falls back to the raw list if the embedded policy fails to load; the deny-side resolution is fatal).
- nono-py lock: 13 pre-existing vulnerability advisories (pyo3, quinn-proto, rustls, h2, crossbeam-epoch). The main-workspace audit gate does not cover them.
- Embedded TUF root v15 expires 2026-11-20.
- `../nono-py/tests/fixtures/override_test_key.pem` holds a private test key, committed in phase 91 (61d9811). It predates this phase and is outside T-122-12-01, whose scope is the plan-12 fixtures only.

---

## Security Audit Trail

| Audit Date | Threats Total | Closed | Open | Run By |
|------------|---------------|--------|------|--------|
| 2026-10-17 | 68 | 68 (61 mitigate verified in code, 7 accept documented) | 0 | gsd-security-auditor (Claude) |

The auditor re-ran these on the current tree, each exiting 0 and running at least 1 test:
- `cargo audit`: 0 vulnerabilities.
- `cargo test -p nono-sandbox --lib net_filter`: 55 passed.
- `cargo test -p nono-sandbox --lib capability::tests::test_localhost_port_range`: 6 passed.
- `cargo test -p nono-sandbox-proxy --lib`: 476 passed.
- `cargo test -p nono-sandbox-cli --bin nono -- proxy_runtime:: proxy_command:: network_policy:: query_ext::`: 148 passed.
- `cargo test -p nono-sandbox-cli --bin nono -- profile:: neth05`: 348 passed.
- `cargo test -p nono-sandbox-cli --bin nono-wfp-service port_range`: 8 passed.
- `cargo test -p nono-sandbox --test sigstore_golden`: 5 passed.

The auditor did not re-run the cross-target clippy gates or the nono-py pytest suite.

---

## Sign-Off

- [x] All threats have a disposition (mitigate / accept / transfer)
- [x] Accepted risks documented in Accepted Risks Log
- [x] `threats_open: 0` confirmed
- [x] `status: verified` set in frontmatter

**Approval:** verified 2026-10-17
