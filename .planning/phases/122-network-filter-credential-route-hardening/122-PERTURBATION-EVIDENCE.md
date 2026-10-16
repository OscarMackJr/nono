# Phase 122 Perturbation Evidence

Plan 122-02 creates this file (NETH-04). Later plans append their sections.

## Protocol

- Preflight: `git status --porcelain crates/` printed nothing before every row.
- One scratch edit in one file per row, located by symbol. Tests run, red names captured with the `running N tests` count, then `git checkout -- <that file>`, then `git status --porcelain crates/` re-checked.
- Every row ends "restored": the post-restore status was empty. No perturbation was committed.
- Test names containing an advisory-id prefix are written here as `<pfx>_...` (public-repo rule).

## NETH-04 (capability.rs, nono-wfp-service.rs)

### Pre-change RED proof

Run on the pre-change logic (checks absent, `validate_wfp_port_range` a stub returning Ok):

- `cargo test -p nono-sandbox --lib capability::tests::test_localhost_port_range` (6 tests): RED = test_localhost_port_range_rejects_zero_end, test_localhost_port_range_rejects_inverted. Green (allowed characterization): accepts_single_port, builder, mutable, rejects_zero_start.
- `cargo test -p nono-sandbox-cli --bin nono-wfp-service port_range` (6 tests): RED = port_range_validator_rejects_ill_formed_ranges, port_range_zero_end_or_zero_start_is_refused, port_range_inverted_is_refused_install_fails. Green (characterization): port_range_single_port_and_normal_range_are_accepted plus the 2 pre-existing range tests.
- The pure `validate_wfp_port_range` could not be made non-cfg: the whole `windows_impl` module is Windows-only, so Linux/macOS cannot cover the emitter tests.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
