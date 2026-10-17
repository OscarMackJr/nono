---
phase: 122-network-filter-credential-route-hardening
plan: 07
subsystem: nono-cli proxy launch
tags: [NETH-05, "#1392", "#1497", "#1789", fail-secure]
requires: ["122-06"]
provides: ["block-net/network.block + upstream proxy hard error", "nono proxy pack-trust gate", "pub(crate) verify_profile_packs"]
key-files:
  modified: [crates/nono-cli/src/proxy_runtime.rs, crates/nono-cli/src/proxy_command.rs, crates/nono-cli/src/profile_runtime.rs, .planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md]
metrics:
  completed: 2026-10-16
---

# Phase 122 Plan 07: NETH-05 CLI hardening Summary

`--block-net` or profile `network.block` combined with an upstream proxy (flag or profile `upstream_proxy`) is now a hard `ConfigParse` error naming both sources and the fix (#1392). `nono proxy --profile` runs `verify_profile_packs` right after `load_profile`, before any credential route or domain list is read (#1789). #1497 is recorded ALREADY SAFE with two characterization tests.

## Commits

| Step | Commit |
| ---- | ------ |
| Task 1 RED tests + `pub(crate)` stub | dd26e8b1 |
| Task 2 implementation | c908534b |
| Task 3 perturbation evidence | 76cfaca0 |

## Gates

- `proxy_runtime::` 46 passed, `proxy_command::` 15 passed (combined run 61), both exit 0.
- Pre-change RED: 4 `*_is_hard_error` tests + `proxy_profile_with_unverified_pack_is_refused` failed on assertion; #1497 tests green by design (D-23 exception).
- Perturbation: 11 rows (1, 1b, 2, 2b, 3, 4, 4b, 5, 6, 7, 8) all red then restored; row 8 shows both #1497 tests red under the widening perturbation; `git status --porcelain crates/` clean.
- fmt, workspace build, clippy `-D warnings -D clippy::unwrap_used --all-targets`: ok. Cross clippy linux-gnu (cross) exit 0; apple-darwin (cargo-zigbuild, SDKROOT unset) exit 0.
- Full `--bin nono`: 1799 passed, 10 failed: the documented Windows baseline set (6 config::, audit_session, profile_cmd init, labels_guard) plus `output::...attestation_downgrade_banner_cold_vs_warm_dedup_marker_latency`, a timing test that passes in isolation (flaky under load, unrelated).

## Deviations

None to the plan's intent. Notes:
- Row 6 (gate moved after the credential read) is not a valid ordering proof (ordering is unobservable; scratch edit had to neuter the call). Recorded as an accepted gap in the evidence file; ordering is guaranteed structurally by the partial move of `loaded.network`.
- D-15: profile-declared routes already pass `validate_profile_custom_credentials` at all three profile load sites (user files, packs, finalize); added test `proxy_profile_route_is_load_validated`. The credential-contains-`/` rule is enforced in nono-proxy at credential load (needs the secret), not at profile load.
- Applied the #1392 error only in `prepare_proxy_launch_options` (the `nono run` / shell path). `nono proxy` has no `--block-net`; profile `network.block` there means strict-filter and is left unchanged.

## Decisions later plans need

- Behaviour change for release notes (plan 11): profile `network.block` + `upstream_proxy` (previously strict-filter ProxyFiltered) and `--block-net` + `--upstream-proxy` (previously silent BlockAll) are now fatal.
- `verify_profile_packs` is `pub(crate)`; any new standalone entry reading profile packs must call it before reading routes.
- #1497: upstream's auto-add of credential upstreams to the allowlist is deliberately not ported; characterization tests `credential_only_config_keeps_allow_all_filter` and `credential_route_upstream_is_not_added_to_active_allowlist` guard it.

## Known Stubs

None.

## Threat Flags

None. T-122-07-01..04 mapped to perturbation rows 5, 1-4b, 8.

## Self-Check: PASSED

Commits dd26e8b1, c908534b, 76cfaca0 present; `git status --porcelain crates/` clean.
