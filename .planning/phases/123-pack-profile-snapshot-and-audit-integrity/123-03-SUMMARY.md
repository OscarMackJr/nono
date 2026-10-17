---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 03
subsystem: audit
tags: [integ-05, golden-vectors, wire-format, audit]
requires: []
provides:
  - "audit::tests::audit_event_payload_golden_vectors (16 rows, full-string JSON + leaf hash + round-trip)"
  - "audit::tests::every_payload_variant_has_a_vector + exhaustive payload_tag + VARIANT_COUNT"
  - "audit::tests::append_failure_returns_err_and_leaves_state_unchanged"
affects: [plan 16 (perturbation proofs)]
key-files:
  modified:
    - crates/nono/src/audit.rs
decisions:
  - "Vectors are the fork's own serializer output; upstream vectors not reused"
  - "Populated CapabilityDecision timestamp uses 500_000_000 ns (Windows SystemTime is 100 ns resolution, so a 250 ns value was not portable)"
  - "Paths in vectors use forward-slash literals so the JSON is identical on Windows and Unix"
metrics:
  tasks: 3
  completed: 2026-10-17
---

# Phase 123 Plan 03: Audit payload golden vectors Summary

Any change to the wire shape of any of the 8 `AuditEventPayload` variants (including the fork-added `PolicyOverrideApplied`) now fails a full-string golden test, and adding a 9th variant fails to compile.

## Commits

- `956dddd0` test: red harness (exhaustive `payload_tag`, `VARIANT_COUNT = 8`, 16-row table with empty expectations)
- `c5e3dfa4` test: vectors pasted and reviewed
- `b07c6552` test: append-failure characterization

## RED evidence (D-01)

With empty expectations `audit_event_payload_golden_vectors` failed with "16 vector mismatch(es)", printing actual JSON and leaf hash for every row (assertion failure, not a compile error). `every_payload_variant_has_a_vector` passed at that point (1 test). `payload_tag` has no `_` arm (read in source; the match lists all 8 variants).

## Vector review

Each row was read against the type definitions. Confirmed: `type` tag is the snake_case variant name; `reject_stage` renders `"after-prompt"` (kebab-case); minimal rows omit every `skip_serializing_if` key (e.g. `redaction_policy`, `zt_audit_hash`, `reject_stage`, `landlock_*`, network optional context fields, command-policy optional fields) while populated rows contain them. Populated key counts (all Options Some / collections non-empty):

| Variant | Populated coverage |
|---|---|
| session_started | 3 top-level keys + all 8 `ScrubPolicyDiff` vec keys |
| session_ended | 3 keys (no optionals exist) |
| capability_decision | entry (4) + request (10 incl. reason, target, access_mask) + Approved grant with raw_handle and protocol_info_blob + reject_stage |
| url_open | 4 keys, error Some |
| network | all 8 optional NetworkAuditEvent fields incl. nested spiffe (6 keys + delegation 3) and capture (3) contexts |
| sandbox_runtime | 5 keys (both landlock fields Some) |
| command_policy | all optional fields incl. env_display and stdio with both streams (5 keys each) |
| policy_override_applied | 5 keys, zt_audit_hash Some, two path hashes |

Note: `url_open.error`, `reason`, `port` etc. serialize as `null` (no skip attribute) - pinned as such in the minimal rows.

## Append-failure test

`append_failure_returns_err_and_leaves_state_unchanged` builds an `AuditRecorder` literal with a read-only `File`, and asserts `Err(NonoError::Snapshot("... Failed to append audit record ..."))` and unchanged `next_sequence`, `previous_chain`, `leaf_hashes.len()`. D-01 exception: characterization, green by design (current `append_event` advances state only after the write). Plan 16 should add a perturbation row: advance state before the write.

## Verification

- `cargo test -p nono-sandbox --lib audit::tests::` : 18 passed, 0 failed (the `audit::tests::` prefix matches 18 tests in total; golden vectors, variant guard and append-failure each ran 1 test).
- `cargo fmt --all -- --check`: clean.
- `cargo clippy -p nono-sandbox --all-targets -- -D warnings -D clippy::unwrap_used`: exit 0.
- Plan's acceptance count of ">= 17" tests is satisfied (18).
- Perturbation proof of the golden test itself was NOT performed here; that is plan 16's job. My own evidence is only the RED run with empty expectations plus eyeball review.

## Cross-target

Only `#[cfg(test)]` code in `crates/nono/src/audit.rs` was added; no cfg-gated Unix branches were touched, so Linux/macOS cross-clippy was not run (Windows-host clippy only). The new tests have not been executed on Linux/macOS; the vectors use forward-slash paths and a 100 ns-safe timestamp to keep them portable, but this is unproven off-Windows.

## Deviations from Plan

None of substance. The golden test collects all mismatches before panicking so one RED run prints all 16 actual rows (a harness choice, not a behavior change). A first draft used a 250 ns timestamp; changed to 500_000_000 ns before the RED commit for Windows SystemTime portability.

## Known Stubs

None.

## Self-Check: PASSED

Files and commits `956dddd0`, `c5e3dfa4`, `b07c6552` exist; STATE.md and ROADMAP.md untouched. This self-check is not security evidence.
