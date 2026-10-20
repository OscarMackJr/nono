---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
plan: 04
requirements: [APPR-04]
key-files:
  modified:
    - crates/nono/src/capability.rs
    - crates/nono/src/query.rs
    - crates/nono/src/lib.rs
    - crates/nono-cli/src/query_ext.rs
---

# Phase 125 Plan 04: covering-capability scan (#1638 absorb) Summary

`CapabilitySet::scan_covering` / `CoveringCapabilities` absorbed policy-free from upstream 26c27d7f; core `QueryContext::query_path` and CLI `query_path` now use most-specific-wins, with a read+write union that is `cfg(not(windows))` only (D-25).

## Commits

- 0bc291a1 `test(125): add red tests for covering-capability scan and read-write union`
- d9352b55 `feat(125): absorb covering-capability scan with unix read-write union`

## RED list (assertion failures before the fix)

- Windows host: `capability::tests::scan_covering_returns_best_and_sufficient`, `query::tests::query_most_specific_grant_wins`, `query_ext::tests::union_rule_is_the_same_in_core_and_cli` (stub: no gate marker).
- Linux container (cross test, stub): `query::tests::query_two_separate_grants_read_write_is_allowed`, `query::tests::query_most_specific_grant_wins` both FAILED (4 passed, 2 failed).
- Green by design on Windows pre-fix: `query_single_cap_insufficient_stays_denied_on_windows`, `windows_keeps_single_cap_sufficiency` (the old behaviour is single-cap). Their value is shown by the perturbation below.
- Unix-only `readwrite_union_names_both_grants` is cfg(not(windows)); it was not run RED (the CLI stub was never built in the container); only its green run is recorded.

## Test results

- `cargo test -p nono-sandbox --lib capability::tests::scan_covering`: 1 passed
- `cargo test -p nono-sandbox --lib query::tests::`: 4 passed (Windows)
- `cargo test -p nono-sandbox --lib`: 962 passed, 0 failed
- `cargo test -p nono-sandbox-cli --bin nono query_ext::tests::`: 44 passed
- `cross test -p nono-sandbox --lib query::` (linux-gnu): 6 passed, exit 0
- `cross test -p nono-sandbox-cli --bin nono query_ext::tests::readwrite_union`: 1 passed, exit 0
- `cargo test --workspace --all-targets --no-fail-fast --no-run`: Finished (nono-ffi compiles); `git diff -- bindings/c` empty
- `cargo fmt --all -- --check`: clean

## Perturbation proof

Removing `#[cfg(not(windows))]` from the CLI union arm (marker kept) makes `windows_keeps_single_cap_sufficiency` and `union_rule_is_the_same_in_core_and_cli` FAIL (42 passed, 2 failed); restored afterwards.

## Gate tails

- linux-gnu `cross clippy --workspace --all-targets ... -D warnings -D clippy::unwrap_used`: exit 101, only `boundary_pointer_banner.rs` errors: `nono_bin` (:38), `combined_output` (:43), `POINTER_TEXT` (:49) never used, plus "could not compile ... due to 3 previous errors" (accepted baseline).
- apple-darwin `cargo-zigbuild clippy` (SDKROOT unset): the same 3 errors, nothing else (4 `^error` lines incl. the summary line).
- No orphaned cross container after runs (`docker ps`: only moby/buildkit infra).

## Deviations

None of substance. The core stub signature follows upstream (`scan_covering(requested: AccessMode, covers)`), not the plan's sketch (`&Path`), as the plan said to mirror upstream; fields are `best_covering/best_sufficient/best_read/best_write`. The D-04 mirror test uses a `// D-25-UNION-GATE` marker comment directly above each `#[cfg(not(windows))]` union arm (source scan of both files). The CLI union result's `source` is "A + B" of both grants.

## Notes for operator / downstream

- Bindings: nono-py / nono-ts / nono-ffi see only a `query_path` behaviour change (most-specific grant now decides; Unix union); no signature or enum change.
- Carry-forward for Phase 126 (WPATH): Windows keeps single-cap sufficiency because `WindowsFilesystemPolicy::covers_path` needs one rule with the requested mode; a union there would report ALLOWED where the engine refuses. Safe over-denial until the engine can union.
- HUMAN-UAT: macOS runtime behaviour of the union (Seatbelt) not exercised; only cross-compiled/clippy'd.
- Files are CRLF in the Windows working copy (git normalises to LF); no content impact.

## Operator decision

**D-25 APPROVED 2026-10-19** (Oscar Mack Jr): Windows keeps single-cap sufficiency; the Read/Write union stays `cfg(not(windows))`; the over-deny is a Phase 126 WPATH carry-forward.
