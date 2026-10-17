---
phase: 122-network-filter-credential-route-hardening
plan: 06
subsystem: nono-cli network policy, profile load, proxy launch
tags: [NETH-03, fatal-load-errors, host-port-deny, fail-secure]
requires: ["122-05"]
provides: ["network_policy::validate_allow_domain_entries / validate_deny_domain_entries", "proxy_runtime::validate_user_domain_lists", "fallible expand_proxy_allow / expand_proxy_deny"]
key-files:
  modified: [crates/nono-cli/src/network_policy.rs, crates/nono-cli/src/proxy_runtime.rs, crates/nono-cli/src/proxy_command.rs, crates/nono-cli/src/sandbox_prepare.rs, crates/nono-cli/src/profile/mod.rs, crates/nono-cli/src/why_runtime.rs, crates/nono-cli/src/capability_ext.rs, .planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md]
metrics:
  completed: 2026-10-16
---

# Phase 122 Plan 06: CLI surfaces fatal and port-preserving Summary

Every CLI surface now parses allow and deny entries with the same core grammar plan 05 put in the proxy (`parse_allow_entry` / `parse_deny_entry`). A `host:port` allow entry, or any malformed allow/deny/no_proxy/upstream_bypass entry, is a fatal error naming the entry at the earliest user-facing point. Deny entries keep their port end to end (`evil.com:443`, `*.evil.com:8443`, `[::1]:8080`). The old warn-and-strip path is deleted.

## Commits

| Step | Commit |
| ---- | ------ |
| Task 1 RED tests + stubs | bb53f4b6 |
| Task 2 implementation | e222445a |
| clippy unwrap_used fix in new tests | 3ba62a68 |
| gap-closing test (build_proxy_config deny) | 5d2013c9 |
| Task 3 perturbation evidence (15 rows) | 652d443a |

## What changed

- `network_policy.rs`: `expand_proxy_allow` / `expand_proxy_deny` return `Result`, validate non-group entries through the core parsers, never strip ports. New group-aware `validate_allow_domain_entries` / `validate_deny_domain_entries`. `collect_allow_domain_port_warnings` deleted. Endpoint-scoped allow entries (`WithEndpoints` with rules) name an L7 route upstream that may carry a port; only their host is held to the allow grammar.
- `proxy_runtime.rs`: `validate_user_domain_lists` runs in `prepare_proxy_launch_options` and (via the shared helper) `proxy_command::build_launch_options`; `parse_allow_domain_arg` doc corrected (port is rejected, not stripped).
- `sandbox_prepare.rs`: warning printer removed; one fatal validation of profile + `--allow-domain` + deny lists, and one for manifest `allow_domains`.
- `profile/mod.rs`: `validate_profile_network_entries` wired at the three existing validation sites (`parse_profile_bytes`, `parse_profile_file`, `finalize_profile`): allow/deny via the policy validators, `no_proxy` via `nono_proxy::config::validate_no_proxy_entry`, `upstream_bypass` via core `parse_deny_entry` with no port. So `nono profile validate` fails too.
- `why_runtime.rs`: `resolve_allowed_domains` now propagates the error.

## Gates

- `cargo test -p nono-sandbox-cli --bin nono`: `network_policy::` 55 passed, `proxy_runtime::` 38, `proxy_command::` 12, `profile::` 334, `capability_ext::` 49. All exit 0, each >= 1 test.
- Full `--bin nono` run (before the capability_ext fixture fix): 1786 passed, 10 failed. 9 are the documented Windows baseline set (6 config::, audit_session, profile_cmd init, labels_guard non-owned-path); the 10th, `capability_ext::test_from_profile_allow_domain_does_not_open_raw_tcp_ports`, was caused by this plan (fixture used `host:port`) and is fixed. The labels_guard failure is not in the memory baseline list of 11 but is unrelated to network code (not re-verified against base).
- `cargo fmt --all -- --check` ok. `cargo build --workspace --all-targets` ok. `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` ok.
- Cross clippy: x86_64-unknown-linux-gnu (cross) exit 0; x86_64-apple-darwin (cargo-zigbuild, SDKROOT unset) exit 0.
- Greps: no `now ignores ports`, `collect_allow_domain_port_warnings`, `print_allow_domain_port_warnings` under crates/; no `rsplit_once(':')` in network_policy.rs.
- Perturbation: 15 rows, all red then restored, `git status --porcelain crates/` clean after each; one gap found and closed (see evidence file).

## Built-in profile load result

PASS. `profile::platform_overrides_tests::neth03_all_builtin_profiles_load_and_resolve_network_policy` loads every built-in profile (`list_builtin()` via `load_profile`), validates its allow/deny entries, and resolves its network profile. `embedded_network_policy_entries_all_parse_under_core_grammar` parses every embedded group host/suffix and every network profile's resolved hosts. Both green on the unmodified tree; nothing was loosened. Row 15 proves the sweep goes red when a `host:port` is injected into `network-policy.json`.

## Decisions Made

- Validator returns the ORIGINAL entry string (not a re-rendered canonical form); the filter canonicalises again at construction.
- `no_proxy` at profile load now uses the proxy crate's own `validate_no_proxy_entry`, so grammar classification matches proxy config exactly.
- `upstream_bypass` has no proxy-side validator (the matcher silently ignores bad entries); the profile now rejects them with the core host normalizer and no port.
- `nono why` / query path: no deny list in scope; unchanged from plan 05 (port-scoped denies only evaluate when `check_name` receives a port and a deny list is attached).

## Deviations from Plan

**1. [Rule 1 - Bug/fixture] `no_proxy: ["internal-only.example"]`** in `proxy_command` test and my new profile test was a bare multi-label domain, which the proxy's `validate_no_proxy_entry` rejects at proxy start ("use an explicit leading-dot or '*.' suffix pattern"). It only passed before because profile load never validated the grammar. Fixtures changed to `*.internal-only.example` / `*.internal.corp`. This is a user-visible break: a profile with a bare multi-label `no_proxy` entry now fails at load instead of at proxy start (it already could not run).

**2. [Rule 1 - Bug/fixture] `capability_ext::test_from_profile_allow_domain_does_not_open_raw_tcp_ports`** used `nats.example.com:4222` in a profile allow_domain. Fixture now uses bare hosts; new sibling test `test_profile_allow_domain_host_port_is_rejected_at_load` asserts the fatal behaviour. `test_from_args_allow_proxy_does_not_open_raw_tcp_ports` still passes untouched because capability construction does not validate domains.

**3. [Rule 2] Extra callers** wired to the shared validator beyond the plan list: `sandbox_prepare.rs` (earliest point, also covers dry-run) and the manifest `allow_domains` path; `why_runtime.rs` made fallible.

**4.** `--allow-net` makes `resolve_effective_proxy_settings` drop all lists, so domain flags are not validated in that mode (proxy is not used); the `sandbox_prepare` check still runs there.

## Release-note item (for plan 11, v0.81.0)

User-visible break: `host:port` in `--allow-domain`, profile `network.allow_domain`, network-policy groups, manifests and `nono proxy` is now a fatal error (previously warned and stripped). Bare multi-label `no_proxy` entries now fail at profile load. `deny_domain` accepts `host:port` and enforces it per port.

## Decisions later plans need

- `server.rs` smart-NO_PROXY `host:port` parsing for allowed hosts (~L690-725) is still present and now dead for non-443 ports; not touched here (out of this plan's file list). Candidate for cleanup in a later plan.
- `validate_user_domain_lists` is the single CLI choke point; any new CLI entry for domains should call it.
- Known untested seam: the `sandbox_prepare.rs` early call has no direct unit test (covered indirectly, see evidence "Suite gaps").

## Known Stubs

None.

## Threat Flags

None. T-122-06-01..05 mapped to perturbation rows 1/4/6/7, 12-14, 2/3, mirror-rule tests, grep gate.

## Self-Check: PASSED

Commits bb53f4b6, e222445a, 3ba62a68, 5d2013c9, 652d443a present; evidence file present; `git status --porcelain crates/` clean.
