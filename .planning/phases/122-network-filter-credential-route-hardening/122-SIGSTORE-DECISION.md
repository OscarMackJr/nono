# Phase 122 sigstore bump decision record (NETH-07)

Started by plan 12; acceptance results filled by plans 13 and 14.

## Target

Per D-27: try 0.15.0 first, then 0.14.0, then older, stopping at the first version that meets the acceptance bar. Current pin: sigstore-verify/sign 0.8.0 (sigstore-trust-root 0.8.0 transitive, plus a direct `=0.9.0` pin).

## Baseline (pre-bump)

Taken 2026-10-17 on the unchanged tree (no Cargo.toml, Cargo.lock, crates/*/src or ../nono-py edits by plan 12). Host: Windows 11.

| Command | Exit | Tests |
|---|---|---|
| `cargo test -p nono-sandbox --lib trust::` | 0 | 194 passed |
| `cargo test -p nono-sandbox --test sigstore_golden` | 0 | 5 passed (new, plan 12) |
| `cargo test -p nono-sandbox-cli --test setup_trust_root` | 0 | 9 passed, 1 ignored |
| `cargo test -p nono-sandbox-cli --test offline_verify_extended_trust_bundle` | 0 | 3 passed |
| `cargo test -p nono-sandbox-cli --test keyless_verify` | 0 | 5 passed |
| `cargo test -p nono-sandbox-cli --test keyless_offline_invariant` | 0 | 1 passed |
| `cargo test -p nono-sandbox-cli --test audit_attestation` | 101 | 0 passed, 2 FAILED (known host baseline: `/bin/pwd` missing; also failing at phase base 387abf07) |

Golden fixtures: `crates/nono/tests/fixtures/sigstore-golden/` (keyed DSSE bundle + SPKI, cosign v3 keyless bundle + production trusted root, override raw-signature vector; provenance in SOURCE). Observation recorded for plan 13: `verify_bundle_keyed` rejects the keyed golden bundle fail-closed ("v0.3 bundle must have inclusion proof": keyed bundles carry no tlog entries); keyed bundles are verified through `verify_keyed_signature`. This is pinned by `keyed_golden_bundle_rejected_by_verify_bundle_keyed_fail_closed`.

### nono-py baseline (../nono-py, branch 44-broker-ffi-lockstep, after plans 08/09 fixed the ProxyConfig literal)

- `maturin build --out <scratch>`: exit 0 (debug profile, wheel `nono_sandbox-0.70.0-cp312-cp312-win_amd64.whl`, compiled against sigstore-verify 0.8.0). Incidental Cargo.lock rewrite reverted; `git -C ../nono-py status --porcelain` is empty.
- pytest (venv in scratchpad, wheel installed; `uv` is not installed on this host). Needed `--basetemp` in the scratchpad because the default `%TEMP%\pytest-of-OMack` dir is access-denied here. Run per file with a timeout:
  - 163 passed, 4 failed, 2 skipped across 12 modules, including `test_override_apply.py` 15 passed, `test_override_wiring.py` 11 passed, `test_live_arm.py` 16 passed.
  - 4 failed, all Windows-platform baseline, not sigstore-related: `test_capability_set.py::...test_multiple_paths` and `test_query.py::...test_context_reflects_caps_at_creation_time` (hard-coded `/var` path), `test_policy.py::...test_validate_deny_overlaps_matches_platform_behavior` and `test_broker_ffi_mapping.py::...test_sandbox_init_error_maps_to_runtime_error` (expect a RuntimeError that Windows does not raise).
  - Not collectable on Windows: `test_integration_exec.py`, `test_proxy_only.py`, `test_sandboxed_exec.py`, `test_smoke.py` (import `sandboxed_exec`, which is Unix-only).
  - `test_confined_run.py` hangs on its first live test under git-bash (timeout 90 s), consistent with the known live-run hang; excluded from the baseline.
  - Compare after-bump runs against exactly this set; any new failure is attributable to the bump.

## Acceptance bar results

(filled by plans 13 and 14)

## Decision and reason

(filled by plan 14)
