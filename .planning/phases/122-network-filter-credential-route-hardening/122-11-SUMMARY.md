---
phase: 122-network-filter-credential-route-hardening
plan: 11
subsystem: planning docs, phase gate
tags: [NETH-05, dispositions, release-notes, phase-gate]
requires: ["122-10"]
provides: ["122-NETH05-DISPOSITIONS.md", "122-RELEASE-NOTES-DRAFT.md", "phase gate End state in 122-PERTURBATION-EVIDENCE.md"]
key-files:
  created: [.planning/phases/122-network-filter-credential-route-hardening/122-NETH05-DISPOSITIONS.md, .planning/phases/122-network-filter-credential-route-hardening/122-RELEASE-NOTES-DRAFT.md]
  modified: [.planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md]
metrics:
  completed: 2026-10-17
---

# Phase 122 Plan 11: NETH-05 dispositions, release-notes input, phase gate Summary

All ten NETH-05 PRs have a recorded disposition with symbol-level evidence and the delivering plan; the v0.81.0 release-notes input is collected; the phase gate is green apart from the known Windows baseline failures, which were reproduced at the phase base. No file under `crates/` was touched.

## Commits

| Task | Commit |
| ---- | ------ |
| 1 dispositions table | ed7b1c4a |
| 2 release-notes draft | 7497046e |
| 3 gate End state in evidence file | 9cd5e8a2 |

## Gate results

- fmt, workspace clippy (`-D warnings -D clippy::unwrap_used --all-targets`), cargo audit (exit 0, 0 vulnerabilities, only the five known unmaintained warnings), cross clippy linux-gnu and apple-darwin (SDKROOT unset): all exit 0.
- Tests: nono-ffi 51, nono lib 892, capability_manifest_schema 40, manifest_types 18, nono-sandbox-proxy 471 + 4 + 6 (5 consecutive full runs, no flake), `--bin nono` 1814/1815 passed with only the known baseline failures, doc tests 10. See the evidence file for the per-binary detail.
- #1606 was re-read before writing the row; it reconfirmed SKIP.

## Deviations from Plan

**1. [Rule 3 - blocking, environmental] Full `cargo test --workspace --all-targets` cannot complete on this host.** Default fail-fast stops at `audit_attestation`; with `--no-fail-fast` the sweep stalls in `env_vars` (live `windows_run_*` tests hang under git-bash) until the 55 minute timeout. The remaining binaries were run individually with a 240 s timeout each. `audit_attestation` (2 tests, `/bin/pwd` missing) and the `env_vars` `windows_run_*` hang were reproduced at base `387abf07` in a scratch worktree (removed afterwards), so they are baseline, not regressions.

**2. Process note.** The `attestation_downgrade_banner_cold_vs_warm_dedup_marker_latency` timing test failed in one `--bin nono` run and passed in the other (flaky, as listed).

## Follow-ups (not in scope)

- Smart-NO_PROXY `host:port` parsing in `crates/nono-proxy/src/server.rs` is effectively dead after plan 05; cleanup later.
- #1606 AppContainer cap-file read ACE routed to the Windows verification SPEC.
- The `env_vars` live-run hang and `audit_attestation` `/bin/pwd` failure are pre-existing Windows host issues.

## Known Stubs

None. The "sigstore (filled by plan 14)" section in the release-notes draft is an intentional placeholder owned by plan 14.

## Self-Check: PASSED

Commits ed7b1c4a, 7497046e, 9cd5e8a2 present; the three files exist; `git status --porcelain crates/` empty; no advisory-id strings in the new docs; STATE.md and ROADMAP.md untouched.
