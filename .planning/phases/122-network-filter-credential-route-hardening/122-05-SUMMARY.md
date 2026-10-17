---
phase: 122-network-filter-credential-route-hardening
plan: 05
subsystem: nono core net_filter + nono-proxy filter/server + nono-cli
tags: [NETH-03, host-port-deny, fatal-load-errors, fail-secure]
requires: ["122-04"]
provides: ["parse_allow_entry / parse_deny_entry / HostPattern / DenyEntry", "HostFilter::try_new / try_new_strict / try_with_denied_hosts", "ProxyFilter::try_new / try_new_strict / try_with_denied_hosts", "HostFilter::check_name(host, Option<u16>)"]
key-files:
  modified: [crates/nono/src/net_filter.rs, crates/nono/src/machine_policy.rs, crates/nono-proxy/src/filter.rs, crates/nono-proxy/src/server.rs, crates/nono-proxy/src/external.rs, crates/nono-proxy/src/config/host_regression.rs, crates/nono-cli/src/query_ext.rs, crates/nono-cli/src/proxy_runtime.rs, .planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md]
metrics:
  completed: 2026-10-16
---

# Phase 122 Plan 05: host:port deny and fatal entry grammar Summary

One typed entry grammar now serves every load path: deny entries accept `host`, `*.domain`, `[v6]`, each with an optional `:port` (u16 1..=65535, no ranges). A port-scoped deny blocks that port only, a bare deny blocks every port, and any matching deny wins over any allow, wildcard allow and allow-all included (D-13). Allow entries reject any `:port` suffix (D-12). Malformed entries (empty label, `*evil.com`, bad IDNA, control char, bare `*` in a deny list) are fatal errors naming the entry (D-06). The infallible `new`/`new_strict`/`with_denied_hosts` are gone on both `HostFilter` and `ProxyFilter`; only `try_*` and `allow_all()` remain. `nono_proxy::server::start` propagates the errors, so the agent daemon and bindings cannot start with a dropped entry.

## Commits

| Task | Commit |
| ---- | ------ |
| 1 RED tests + stubs | 9b2125a6 |
| 2 Grammar, port-scoped deny, fallible constructors, start() choke point, internal strip | d3b4c435 |
| 3 Perturbation evidence (15 rows) | 39f2ba87 |

## Gates

- `cargo test -p nono-sandbox --lib`: 892 passed; `net_filter` selector 50 passed.
- `cargo test -p nono-sandbox-proxy`: lib 440 passed, plus 4 + 6 integration tests, all green.
- `cargo test -p nono-sandbox-cli --bin nono -- proxy_runtime:: query_ext::`: 57 passed (proxy_runtime:: alone 32); `network_policy:: proxy_command:: launch_runtime::` 58 passed. The full `--bin nono` sweep is deferred to plan 11.
- `cargo fmt --all -- --check` ok; `cargo build --workspace --all-targets` ok (bindings/c, nono-agentd compile); local clippy `-D warnings -D clippy::unwrap_used` clean.
- Cross clippy x86_64-unknown-linux-gnu (cross): exit 0. x86_64-apple-darwin (cargo-zigbuild, SDKROOT unset): exit 0.
- Greps: no `HostFilter::new(`/`new_strict(`/`ProxyFilter::new(`/`new_strict(` and no `strip_prefix('*')` anywhere under crates/ or bindings/.
- Perturbation rows 1-15 each red then restored, no suite gaps, `git status --porcelain crates/` empty.

## Decisions Made

- `*` (bare) is allowed in an allow list and keeps its old meaning (matches every host, stored as an empty suffix); it is rejected in a deny list.
- Wildcard on an IP (`*.1.2.3.4`) and `*` anywhere but a leading `*.` label are malformed.
- Unbracketed IPv6 (two or more colons) is malformed in entries; use `[v6]`.
- Error text names the entry with `{:?}` formatting and the reason class; allow `host:port` text is "use the bare host (port-scoped allow is not supported)".
- `nono why` (`query_network`): has no deny list in scope, so it can never see a deny entry of any kind. It now calls `check_name(domain, Some(port))` then `check_host`, so port-scoped denies are honoured whenever a deny list is attached to the filter. If the allowlist itself fails the grammar it reports `Denied { reason: "invalid_allowlist" }` and NEVER falls back to allow-all (test `test_query_network_invalid_allowlist_is_denied_not_allow_all`). Core `check_host(host, ips)` still composes with `port = None`, so port-scoped denies are only evaluated via `check_name` with a port. Plan 06 should document this in the `nono why` doc if it wires deny lists into the query path.
- `ProxyFilter::check_host_with_resolver` and `check_name_only` now pass the real request port into `check_name`.
- Proxy errors surface as `ProxyError::Config(<NonoError text>)`.

## Deviations from Plan

**1. [Rule 1 - Bug/blocked test] `server::tests::test_no_proxy_includes_hosts_with_matching_connect_port`** used `server.internal:4222` as an `allowed_hosts` fixture, which is now a fatal D-12 error. The fixture entry and its negative assertion were removed (comment points at the new rejection test). Left as-is: the smart-NO_PROXY derivation in `server.rs` (~L690-725) still contains `host:port` parsing code for allowed hosts. It is now unreachable for ports other than the implicit 443 and can be simplified in a later plan (not removed here to keep the diff to the plan's scope).

**2. [Rule 2] Endpoint route upstream parse errors are fatal.** The internal strip in `proxy_runtime.rs` parses the upstream with `url::Url`; an unparseable `http(s)://` upstream returns `NonoError::ConfigParse` rather than being pushed raw.

**3. Extra perturbation row 15** (server deny-list swallow) added beyond the 14 planned, because rows 12 and 15 share one looping test.

Plain user `allow_domain` strings that carry `:port` (see `parse_allow_domain_arg` doc, which says the port is stripped downstream) now fail at proxy start through `try_new`. The CLI-side handling of those user entries (and `collect_allow_domain_port_warnings`) is plan 06's wiring; only the CLI-generated endpoint upstream entries were fixed here per plan.

## Known Stubs

None.

## Threat Flags

None. T-122-05-01..05 each have a perturbation row (11/15, 8/9/12, 3, 10, 13).

## Self-Check: PASSED
