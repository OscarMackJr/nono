---
phase: 122-network-filter-credential-route-hardening
plan: 14
subsystem: sigstore bump, nono-py migration
tags: [NETH-07, sigstore, 0.15.0, nono-py]
requires: ["122-13"]
provides: ["nono-py on sigstore 0.15.0", "bar (c) pass", "final sigstore decision record"]
key-files:
  modified: [../nono-py/Cargo.toml, ../nono-py/Cargo.lock, ../nono-py/src/override.rs, 122-SIGSTORE-DECISION.md, 122-RELEASE-NOTES-DRAFT.md, 122-PERTURBATION-EVIDENCE.md]
  created: [../nono-py/tests/fixtures/override-vector.json]
metrics:
  completed: 2026-10-17
---

# Phase 122 Plan 14: nono-py migration to sigstore 0.15.0 and final decision Summary

nono-py migrated to sigstore 0.15.0 with only the D-02 API deltas; bar (c) matches the plan-12 baseline exactly (163 passed / 4 baseline Windows failures / 2 skipped), the operator approved the lockfile new-crate review, and the final decision is recorded: sigstore 0.15.0, no fallback.

## Commits

| Task | Repo | Commit |
|---|---|---|
| 1 nono-py migration + golden vector tests | nono-py | 88978df |
| 1 bar (c) and lockfile review records | nono | 9da418a2 |
| 3 finalize decision, release notes, evidence | nono | 8cbc6e07 |

Task 2 was the blocking human checkpoint: approved by the operator 2026-10-17 (glob 0.3.4, linux-keyutils 0.2.5).

## Deviations from Plan

1. **[Rule 3] Golden vector test is Rust, not Python.** `verify_ecdsa_digest` is `pub(crate)` with no Python-visible wrapper, so the plan's stated fallback was used: `#[cfg(test)] mod golden_vector` in `src/override.rs` (3 tests) rather than `tests/test_override_golden_vector.py`.
2. **Incidental lock change in nono-py.** Re-resolving the path dependency also picked up core commit d33e1f44 (keyring linux-native): adds `linux-keyutils`, removes dbus crates. Reviewed and approved with the rest.

## Findings for the operator (follow-ups, none fixed here)

- nono-py `cargo audit`: 13 pre-existing vulnerability advisories (pyo3, quinn-proto, rustls, h2, crossbeam-epoch), identical before and after; none from sigstore.
- TUF root v15 expires 2026-11-20; `verify_bundle_keyed` deletion; NASM/`prebuilt-nasm` on Windows core builds; stale CLAUDE.md MSRV text; old-binary-reads-0.15-cache untested.

## Known Stubs

None.

## Self-Check: PASSED

Commits 88978df (nono-py), 9da418a2 and 8cbc6e07 present; `git status --porcelain crates/` empty; final `cargo audit` exit 0; STATE.md and ROADMAP.md untouched; nothing pushed.
