---
phase: 122-network-filter-credential-route-hardening
fixed_at: 2026-10-17T00:00:00Z
review_path: .planning/phases/122-network-filter-credential-route-hardening/122-REVIEW.md
iteration: 1
findings_in_scope: 6
fixed: 6
skipped: 0
status: all_fixed
---

# Phase 122: Code Review Fix Report

**Source review:** 122-REVIEW.md (CR-01, WR-01..WR-05). Info items out of scope except IN-01, which is part of the CR-01 class and was fixed with it.

**Summary:** findings in scope 6, fixed 6, skipped 0. Branch `milestone/v2.13-carryforward-closeout`, one commit per finding, not pushed.

## Fixed Issues

### CR-01: IPv4-mapped IPv6 literal bypasses user IP deny entries

**Commit:** 46f95749
**Files:** `crates/nono/src/net_filter.rs`, `crates/nono-proxy/src/filter.rs`, `crates/nono-proxy/src/config.rs`
**Fix:** `normalize_host` now applies `canonical_ip` to every IP result (bracketed path and `url::Host::Ipv6`), so deny entries, allow entries, request hosts, the metadata check and the address the proxy dials all see the IPv4 form. Entries are parsed with the same normalizer, so `[::ffff:a.b.c.d]` in a deny/allow list also collapses. Class sweep: `is_metadata_ip` is now the exported `nono::net_filter::is_cloud_metadata_ip` and `proxy::config::is_proxy_denied_metadata_ip` delegates to it (IN-01, removes the drifted duplicate). `BypassMatcher` (IN-06) and `normalise_no_proxy_host` do not make allow/deny decisions and were left alone.
**Tests:** core `normalize_host_collapses_ipv4_mapped_ipv6`, `check_name_denies_ipv4_mapped_variant_of_denied_ip_in_all_modes` (allow-all, bare `*`, allowlist; bare and port-scoped denies; mapped in request, mapped in entry), `mapped_metadata_literal_is_denied_by_name_and_by_resolved_ip`, `mapped_allow_entry_matches_plain_ipv4_request`; proxy recording-resolver `ipv4_mapped_variant_of_denied_ip_is_denied_before_resolver` (denied before the resolver in three modes, and an allowed mapped literal is dialed as IPv4); config `proxy_denied_metadata_ip_collapses_ipv4_mapped_ipv6`.
**Perturbation:** with the two `canonical_ip` calls reverted in `normalize_host`, 3 core tests (`normalize_host_collapses_ipv4_mapped_ipv6`, `check_name_denies_ipv4_mapped_variant_...`, `mapped_allow_entry_...`) and the proxy test went RED; restored, all green.
**Status:** fixed (security logic; reviewer sign-off advised).

### WR-01: endpoint-scoped allow widened to the bare host on every port

**Commit:** 271f8fd9
**File:** `crates/nono-cli/src/proxy_runtime.rs`
**Fix:** a non-default port on an endpoint-route upstream (`url::Url::port()` is `Some`) is now a named fatal `ConfigParse` error instead of pushing the bare host into `plain_hosts`. Default-port upstreams still push the host as before.
**Tests:** `endpoint_route_upstream_port_is_rejected_not_widened` (replaces the test that locked in the widening), `endpoint_route_upstream_default_port_reaches_allowlist_as_bare_host`.
**Status:** fixed: requires human verification (see Operator flags).

### WR-02: port-less public checks skipped port-scoped denies

**Commit:** 2023982e
**Files:** `crates/nono/src/net_filter.rs`, `crates/nono-proxy/src/filter.rs`
**Fix:** kept the API (no caller churn). `check_name(host, None)` now fails secure: a port-scoped deny that matches the host denies it when the port is unknown. Known ports are unchanged. This makes `HostFilter::check_host` and `ProxyFilter::check_host_with_ips` safe. Docs updated.
**Tests:** `wr02_port_less_composed_check_does_not_skip_port_scoped_denies`, `wr02_check_host_with_ips_does_not_skip_port_scoped_denies`; `neth03_*` assertions that locked in `None` skipping were inverted.
**Status:** fixed: requires human verification (behavior change for port-less callers: stricter).

### WR-03: `nono why --host` ignored the deny list

**Commit:** e6447678
**Files:** `crates/nono-cli/src/query_ext.rs`, `why_runtime.rs`, `sandbox_state.rs`, `execution_runtime.rs`
**Fix:** `query_network` takes the expanded deny list and applies it with `try_with_denied_hosts` (invalid list -> `invalid_denylist` denial, fail secure). `why_runtime` expands the profile `deny_domain` (group names resolved, errors fatal). For `--self`, `SandboxState` gained a backward compatible `denied_domains` field (serde default, skipped when empty) written from the proxy options at launch. The false comment is replaced. The post-gate `check_host(&domain, &[])` was replaced with `Allow` because the port-less composed check would now (correctly, per WR-02) deny port-scoped entries regardless of port.
**Tests:** `test_query_network_applies_deny_list` (bare, port-scoped on/off port, wildcard, trailing dot, mapped IPv4; empty and `*` allowlists), `test_query_network_invalid_denylist_is_denied`.
**Status:** fixed.

### WR-04: lost `\` line continuations

**Commit:** a6434123
**Files:** `proxy_runtime.rs` (#1392 message), `nono-proxy/src/config.rs` (2 rate-limit messages), `profile/mod.rs` (upstream_bypass), `bin/nono-wfp-service.rs` (port-range refusal), `trust/bundle.rs` (test message). A scan of added lines in `387abf07..HEAD` for multi-space runs inside literals found only these sites; remaining hits are comment alignment.
**Tests:** `assert_no_space_runs_d16` pins the #1392 sentence and absence of double spaces in the three #1392 tests; the WR-05 commit adds the same check for the rate-limit messages.
**Status:** fixed.

### WR-05: duplicate normalized `route_rate_limits` keys

**Commit:** 5e4f3756
**File:** `crates/nono-proxy/src/config.rs`
**Fix:** `validate_route_rate_limits` tracks normalized labels in a `HashSet`; a repeat is a named load error ("declares the route more than once").
**Tests:** `rate_limits_duplicate_normalized_keys_rejected` (three key-pair spellings, looser limit second), `rate_limit_error_messages_have_no_embedded_space_runs`.
**Status:** fixed.

## Gates (all on the final tree)

| Gate | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` | exit 0 |
| `cargo build --workspace --all-targets` | exit 0 |
| `cargo test -p nono-sandbox --lib` | 897 passed, 0 failed |
| `cargo test -p nono-sandbox-proxy --all-targets` | 476 + 4 + 6 passed, 0 failed |
| `cargo test -p nono-sandbox-cli --bin nono -- proxy_runtime:: network_policy:: query_ext:: profile:: why_runtime::` | 478 passed, 0 failed |
| `cross clippy --workspace --target x86_64-unknown-linux-gnu` | exit 0 |
| `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin` (SDKROOT unset) | exit 0 |

## Operator flags

- **WR-01 behavior change (product decision):** `--allow-domain https://host:PORT/path/**` with a non-default port is now a fatal error. Before this phase it was inert (the pushed `host:port` entry never matched), so no working config is broken, but the failure is now loud. If you want port-qualified endpoint upstreams to work, that needs the deferred port-scoped allow capability (D-12).
- **WR-02 behavior change:** port-less `check_host` / `check_host_with_ips` / `check_name(.., None)` now deny when a port-scoped deny matches the host on any port.
- **WR-03 state-file change:** `NONO_CAP_FILE` JSON gains an optional `denied_domains` array. Old files still parse.
- **Working-tree note:** `crates/nono-cli/src/why_runtime.rs` is CRLF in the working copy (index is LF via `eol=lf`); git normalizes on add, content unaffected.
- **Not fixed (Info, out of scope):** IN-02..IN-07. IN-06 (`BypassMatcher` not normalized) and IN-07 (`why_runtime` raw-list fallback on policy load failure) are small fail-closed candidates for a follow-up.
- **Tooling hazard seen:** shell heredocs passed through the Bash tool joined `\`+newline inside Python string literals, which is the same mechanism that likely produced WR-04. Source edits with continuations were made with the Edit tool and verified.
- Isolation: edits were made directly on the branch in the main working tree rather than a temporary worktree (caller specified the branch; the working tree had only an unrelated untracked file).

---

_Fixed: 2026-10-17_
_Fixer: Claude (gsd-code-fixer)_
_Iteration: 1_
