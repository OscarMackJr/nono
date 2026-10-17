---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 11
subsystem: nono-cli profile credentials
tags: [security, credentials, schema, INTEG-06]
requires: ["123-08"]
provides:
  - "env_credentials merge: child wins by destination env var (#1533)"
  - "validate_oauth2_auth: client_assertion is mutually exclusive with client_id/client_secret (#1607)"
  - "validate_credential_key / env_var-required / env_credentials: keyring:// structural validation (#1931)"
  - "scoped model-to-schema parity test for CustomCredentialDef and OAuth2Config"
affects: [crates/nono-cli/src/profile/mod.rs, crates/nono-cli/data/nono-profile.schema.json]
requirements-completed: [INTEG-06]
completed: 2026-10-17
---

# Phase 123 Plan 11: profile credential cluster Summary

Closes three credential gaps in the profile loader: two env_credentials keys can no longer target one destination variable (child wins), an OAuth2 route cannot set both `client_assertion` and a plain `client_id`/`client_secret`, and `keyring://` credential keys are structurally validated (malformed ones are fatal `ProfileParse` naming the credential).

## Commits

| Task | Commit | Message |
|------|--------|---------|
| 1 (RED) | 3efd97d7 | test(123): add red tests for profile credential merge and validation |
| 2 (GREEN) | f7aef8c4 | fix(123): resolve env credential destination conflicts and validate keyring and assertion credentials |
| 3 (RED) | 8e179b89 | test(123): add red schema parity tests for credential sections |
| 3 (GREEN) | 7a8d641d | fix(123): align profile schema credential sections with the model |

## RED list (D-01), from the actual pre-change run

Failed on assertion: all 4 `custom_credential_keyring_*` tests, `oauth2_client_assertion_and_client_id_mutually_exclusive`, `oauth2_client_assertion_and_client_secret_mutually_exclusive`, `env_credentials_child_overrides_base_by_destination_env_var` (7 of 9). Note `custom_credential_keyring_uri_malformed_rejected_naming_credential` was RED because the old bare-key error was not the keyring structural error (it did reject, with the wrong message).

D-01 exception, green by design (characterization): `oauth2_client_assertion_alone_is_accepted`, `env_credentials_distinct_destinations_are_both_kept`.

Task 3: `schema_keyring_uri_documented` RED; `schema_covers_custom_credential_fields` was GREEN on arrival (see Follow-ups).

## Verification

- `profile::tests::` : 229 before -> 240 after (+11), all pass. Each selector ran >= 1 test (keyring 4, oauth2_client_assertion 4 incl. one pre-existing regression test, env_credentials_child 1, schema_ 2).
- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean (Windows host); `cargo build -p nono-sandbox-cli` ok.
- Cross-target clippy NOT run: nothing cfg-gated was touched (profile/mod.rs credential logic and schema JSON only).

## Deviations from Plan

- **Added (within plan latitude):** `validate_env_credential_keys` now also validates `keyring://` keys, since the fork's env_credentials accepted them unvalidated (fell through the URI chain). Fail-closed; covered indirectly, no dedicated test for the env_credentials keyring path.
- The plan's "oauth2_client_assertion selector runs 3 tests / 2 fail" is 4 tests / 2 fail because a pre-existing test shares the prefix.
- Schema: also documented `keyring://` on `env_var` and the co-set rejection on `client_assertion`.

## Follow-ups (for plan 17 disposition)

- Parity test found NO missing properties for CustomCredentialDef/OAuth2Config: the schema already had every model field. The only schema delta was documentation. Drift in other sections (e.g. CaptureConfig, SpiffeAuthConfig sub-fields, rest of the Profile model) was NOT examined; the test is scoped to the two top-level credential structs, and only checks field-name presence, not types.
- `merge_profiles` env_credentials now clones the child mapping once (negligible); no behavior concern.

## Known limits (not proven)

- Destination-override relies on exact string equality of destination env var names (case-sensitive; on Windows env vars are case-insensitive, so `foo` vs `FOO` would not collide). Not handled.
- Within a single profile, two keys targeting one destination are not rejected (only cross-merge is resolved).
- Executor self-check is not security evidence; perturbation proof is plan 17.

## Known Stubs

None.

## Threat Flags

None.

## Self-Check: PASSED

- Commits 3efd97d7, f7aef8c4, 7a8d641d, 8e179b89 present; STATE.md and ROADMAP.md untouched; the untracked charter file was not committed.
