---
phase: 126-path-semantics-adaptations
plan: 03
subsystem: path-semantics
tags: [windows, deny-within-allow, glob-deny, security, spike-2019]
requires: [126-01, 126-02]
provides:
  - "deny_model::validate_deny_overlaps(&DenySet, &CapabilitySet): refuses on Linux and Windows, no-op on macOS"
  - "deny_model::grant_overlaps_deny: the single refuse/report predicate"
  - "DenySet::from_parts"
affects: [126-04 (built-in proof), 126-05 (typestate), 126-08 (daemon include), 126-10 (SPIKE-2019 artifact)]
key-files:
  modified:
    - crates/nono-cli/src/deny_model.rs
    - crates/nono-cli/src/policy.rs
    - crates/nono-cli/src/capability_ext.rs
    - crates/nono-cli/src/sandbox_prepare.rs
    - crates/nono-cli/tests/deny_overlap_run.rs
    - crates/nono/src/path.rs
decisions:
  - "Hop locations and file grants are treated as single locations (conflict when at or under a deny); a hop that is an ancestor of a deny is already caught by the resolved target"
  - "A group-sourced file grant exactly equal to a deny is skipped by the check (dropped earlier by remove_exact_file_caps_for_paths); user-intent equal grants refuse (D-22)"
  - "Windows refusal text: 'Deny-within-allow is not enforceable on Windows ... Narrow the allow ... or lift the deny with bypass_protection'; Linux sentence kept verbatim"
metrics:
  tasks: 3
  completed: 2026-10-21
---

# Phase 126 Plan 03: Deny-within-allow refusal on Windows Summary

Deny-within-allow now refuses to start on Windows as on Linux, through one shared predicate that also serves the macOS report path; file grants, equal grants, link hops and glob roots are no longer silent no-ops.

## Commits
- a6312d23 fix: `collect_link_hops` skips bare prefix/root components (see Deviations)
- b965d0c6 feat: shared predicate, DenySet-based `validate_deny_overlaps` (moved into `deny_model.rs`, re-exported from `policy.rs`), override/report/group-lookup helpers migrated onto `nono::paths_*` and the DenySet. Tasks 1 and 2 are one commit because the `&mut DenySet` signature change made them inseparable at compile time.
- 1c06d669 test: end-to-end `deny_overlap_run` on Linux and Windows, Windows sibling of the post-CWD overlap test (Task 3)

## What changed
- `validate_deny_overlaps`: gate is `linux || windows`; `if cap.is_file { continue; }` deleted; every cap is checked at its resolved path plus each `collect_link_hops(&cap.original)` hop (hop error propagates, fail closed); glob roots: dir allow containing the root refuses, file allow matching the glob refuses, and for `**` patterns any dir allow inside the root refuses.
- `apply_deny_overrides` takes `&mut DenySet`, uses `paths_eq`/`paths_start_with`, and a bypass also removes glob roots under the bypassed path. `find_denied_user_grants` uses `grant_overlaps_deny`; `find_deny_group_for_path` uses `paths_eq`.
- Carry-forward: the four `#[allow(dead_code)]` items from 126-02 (`is_empty`, `retain_paths`, `retain_glob_roots`, `GlobDenyRoot::matches`) are all used now and the allows are gone (`grep allow(dead_code) deny_model.rs` empty).
- `PreparedCaps` unchanged (still `deny_paths` + `glob_roots`); `sandbox_prepare.rs` and test callers rebuild a `DenySet` via `DenySet::from_parts`.

## TDD / RED evidence (D-00)
Deviation in ordering: the implementation was written before the new tests were run, so RED was recorded afterwards by perturbation rather than against an unchanged tree. Perturbations (each restored, sequential, no edits during runs):
- Old Linux-only gate: 13 tests RED (9 `deny_model::tests`, `file_grant_inside_denied_dir_is_refused`, `shared_predicate_agreement...`, `glob_root_dir_grant...`; plus others). This is the pre-change behaviour on the Windows host.
- File-cap `continue` restored: 5 RED (`file_grant_under_denied_dir_conflicts`, `file_grant_exact_equal...`, `glob_root_file_grant_matching...`, #2019 test, shared_predicate).
- `Path::starts_with` instead of `paths_start_with`: 2 RED (`predicate_windows_case_and_verbatim_spellings_overlap`, `windows_case_variant_deny_conflicts`).
- Hop loop removed: 1 RED (`junction_hop_location_under_deny_conflicts`; the unix symlink variant ran green only under cross, below).
- Glob-root loop removed: 4 RED. `**` branch dropped: 1 RED (`glob_root_globstar_refuses_inside_root_single_star_does_not`).
- Task 2: `find_denied_user_grants` back to open-coded compare -> `shared_predicate_agreement_between_refuse_and_report` RED; glob-root retain disabled -> `glob_root_dir_grant_refused_and_bypass_lifts_it` RED; raw `==`/`starts_with` in bypass -> `apply_deny_overrides_case_variant_lifts_deny_on_windows` RED.
- Task 3: validate call removed from `sandbox_prepare.rs` re-validation -> `deny_overlap_run` did not terminate (nono launched the child, the test hung; killed, restored). This counts as RED by non-refusal. Note the plan's claim that the capability_ext Windows sibling also goes RED is inaccurate: that test calls `validate_deny_overlaps` directly, so it is independent of the sandbox_prepare call site.

## Gates
- `cargo fmt --all -- --check` clean.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean; `cargo clippy -p nono-sandbox-cli --bin nono-agentd --all-targets ...` clean.
- `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` exit 0.
- `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset) exit 0.
- Full Windows `--bin nono`: 2165 passed, 9 failed, 2 ignored; the 9 are exactly the known baseline (audit_session x1, config::tests x6 incl. nono_home_dir_* and user_state_dir, labels_guard x1, profile_cmd short_name x1).
- `nono-sandbox` lib `path::` 26 passed (new canonical-prefix test).
- `deny_overlap_run`: 2 passed on the Windows host (dir deny, glob-root deny).

## Spike evidence (#2019, D-06) for plan 10
Question: does an explicit FILE grant inside a denied directory get silently allowed? Answer: yes on Linux, yes on Windows (once the gate lifted), no on macOS.
- Linux: `cross test --target x86_64-unknown-linux-gnu -p nono-sandbox-cli --bin nono policy::tests::file_grant_inside_denied_dir_is_refused` -> 1 passed (exit 0). Same target: `deny_model::tests::` 19 passed (includes the unix symlink `link_hop_location_under_deny_conflicts`), `capability_ext::tests::test_prepared_caps` 2 passed, `policy::tests::shared_predicate` 1, `glob_root_` 1, `apply_deny_overrides` 1, `test_validate_deny_overlaps` 3 passed. NOTE: a bare `cross test` (no `--target`) on this host builds for Windows, not Linux; I first ran it that way, noticed the Windows-only test names in the output, and reran with the explicit target. The plan's verify line omits `--target`.
- Windows: the RED run under the old Linux-only gate failed `file_grant_inside_denied_dir_is_refused` by assertion; GREEN after the lift.
- macOS: reasoning is that Seatbelt platform deny rules are emitted after the allows, so the deny wins; `find_denied_user_grants` reports the same grant via the shared predicate (asserted in the #2019 test on every OS). The darwin zigbuild clippy is a compile check only.
- The #2019 test also covers the lift half: deny the exact file + `apply_deny_overrides` for that file clears the check.

## Deviations from Plan

**1. [Rule 1 - Bug] `collect_link_hops` failed on every canonical Windows path.** Plan 01's walk called `symlink_metadata` on the bare `\\?\C:` prefix, which errors ("Incorrect function"), so with fail-closed hop errors every canonical grant would have refused. Fix: skip `Prefix`/`RootDir` components; regression test `link_hops_canonical_path_prefix_is_not_inspected`. Commit a6312d23 (file `crates/nono/src/path.rs`, outside this plan's list).

**2. [Rule 1 - Bug] Hop semantics.** First implementation reused the directory-grant direction for hops, so a link under a deny dir whose target lies elsewhere was not flagged. Hops are now treated as point locations (at or under the deny).

**3. [Rule 1 - Bug, test premise] `--allow-cwd` grants nothing without a profile workdir access level** (`WorkdirAccess` defaults to `None`). The pre-existing `deny_overlap_run` profile had no `workdir`, so on Linux the old test only passed through its "runtime denial" alternative, and on Windows the refusal never fired. Both repro profiles now set `"workdir": {"access": "read"}`, making the pre-flight refusal the asserted path.

**4. Tasks 1 and 2 share one commit** (signature coupling); implementation preceded tests (see TDD section).

**5. Hop-collection-error fail-closed** is by `?` propagation and has no direct test (an unreadable name surrogate cannot be built portably; covered at the primitive level by plan 01's injected-`read_link` test).

## Known Stubs
None.

## Threat Flags
None beyond the plan's threat model. T-126-03-07 (false-positive refusals on built-in groups) is deliberately left to plan 04; a full run of `--bin nono` showed no new failures, but real built-in profile launches on Windows were not exercised here.

## Self-Check: PASSED
Files exist: deny_model.rs, policy.rs, capability_ext.rs, sandbox_prepare.rs, deny_overlap_run.rs, path.rs, this SUMMARY. Commits a6312d23, b965d0c6, 1c06d669 present in git log. STATE.md / ROADMAP.md untouched.
