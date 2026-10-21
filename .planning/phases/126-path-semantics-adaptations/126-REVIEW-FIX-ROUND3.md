---
phase: 126-path-semantics-adaptations
fixed_at: 2026-10-21T00:00:00Z
review_path: .planning/phases/126-path-semantics-adaptations/126-REVIEW-ROUND3.md
iteration: 3
findings_in_scope: 7
fixed: 7
skipped: 0
deferred: 1
status: all_fixed
---

# Phase 126: Code Review Fix Report (Round 3)

**Fixed at:** 2026-10-21
**Source review:** .planning/phases/126-path-semantics-adaptations/126-REVIEW-ROUND3.md
**Iteration:** 3

**Summary:**
- Findings in scope: 7 (operator scope: CR-01..CR-05, WR-01, WR-02)
- Fixed: 7
- Skipped: 0
- Deferred by operator scope: 1 (IN-01)

Work was done directly on the main checkout (`milestone/v2.13-carryforward-closeout`); no worktree was created. Every perturbation used the same method: back up the file to the scratchpad, perturb it, show the test RED, then copy the backup back. `git checkout` and `git restore` were not used on `crates/`.

Each fix closes a class of inputs, as the operator required, not only the literal repro. For CR-01/02/03 the class is every grant spelling the OS accepts. Those three fixes are layered: in the Windows round-2 repros, reverting any single layer is still caught by another layer or refuses as a walk error. So the end-to-end proof reverts all three layers together.

## Fixed Issues

### CR-05: Profile `filesystem.deny` was ignored by `nono run`
**Files modified:** `crates/nono-cli/src/capability_ext.rs`, `crates/nono-cli/src/policy.rs` (test), `crates/nono-cli/tests/deny_overlap_run.rs`
**Commit:** 691ee646
**Applied fix:**
- New `profile_deny_sources` lists every profile deny list. `from_profile` routes `filesystem.deny` and `policy.add_deny_access` through the same raw-entry gate.
- Class guards:
  - `every_profile_deny_source_reaches_the_deny_set` builds one profile per source, with a literal and a glob entry each.
  - `profile_schema_deny_keys_are_all_classified` checks every array-valued schema key named `*deny*`. It must either be wired or be explicitly classified as not a path deny; this test caught `network.deny_domain`.
- The daemon-parity test now builds the CLI side through `CapabilitySet::from_profile`.
- New e2e test: `run_allow_cwd_with_profile_filesystem_deny_under_workdir_fails_closed`, with both a `$WORKDIR` entry and an absolute entry.
- `run_nono` in `deny_overlap_run.rs` is now bounded to 60s. Before this, a regressed refusal hung forever on a launched child, which the perturbation showed.

**Perturbation:** restoring the `add_deny_access`-only loop made the unit test and the e2e test RED.

### CR-02: The hop walk diverged from Win32 and silently truncated on NotFound
**Files modified:** `crates/nono/src/path.rs`, `crates/nono-cli/src/deny_model.rs`
**Commit:** 5e0ab313
**Applied fix:**
- `os_walk_form` makes the walk input absolute, and also every restart after a link. On Windows it removes `.`/`..` lexically, as Win32 does; the verbatim prefix is stripped first. On Unix `..` is resolved physically.
- A missing component is now an error.
- The walk must end at the same object as `canonicalize(path)`; if it does not, the walk refuses as diverged.

**Tests:**
- `link_hops_missing_component_fails_closed`
- `link_hops_walk_diverging_from_os_fails_closed` (an injected lying `read_link`)
- `link_hops_follow_win32_lexical_parent_dir_removal` (Windows)
- `link_hops_resolve_parent_dir_physically_on_unix`
- `grant_spelled_through_lexically_removed_link_refuses_under_both_mirrors` (the review repro, with non-verbatim spellings). It asserts that the refusal is a conflict naming `l2`, not a walk error.

**Perturbations:**
- No lexical normalization: the Win32 test went RED, and the CLI test refused for the wrong reason, a walk error.
- NotFound truncation restored: the missing-component test went RED.
- Both together: the CLI test accepted (fail-open), i.e. RED.
- Divergence check disabled: the divergence test went RED.

### CR-01: Hop locations and spellings were raw, not canonical
**Files modified:** `crates/nono/src/path.rs`, `crates/nono-cli/src/deny_model.rs`, `crates/nono-cli/tests/deny_overlap_run.rs`
**Commit:** 9b1e17f1
**Status:** fixed: requires human verification (new Windows FFI)
**Applied fix:**
- The hop location is the canonical location of the link entry itself:
  - On Windows the entry is opened with `FILE_FLAG_OPEN_REPARSE_POINT`, and `GetFinalPathNameByHandleW` gives the normalized long name. This fixes 8.3 and case in the link's own name.
  - Elsewhere the link-free parent is canonicalized.
- The spelling is the location plus the tail. On Windows each tail name is read back in its on-disk form.
- `validate_deny_overlaps` refuses when `cap.original` no longer resolves to `cap.resolved`, for example after a cwd change, because the walk would then judge another path.

**Tests:**
- `link_hops_are_canonical_for_case_and_short_name_spellings` (lib, Windows; 8.3 was exercised on this host)
- Exact-canonical assertions in `link_hop_spellings_pair_each_hop_with_the_path_through_it`
- `grant_spelling_variants_through_link_in_region_refuse_under_both_mirrors` (ASCII and non-ASCII case, 8.3)
- `grant_that_no_longer_resolves_to_its_target_refuses`
- e2e `run_relative_grant_through_link_in_deny_region_fails_closed` (the review repro: `app`, `.\app`, and absolute)

**Perturbations:**
- Raw hop recording: 2 lib tests and the CLI variants test went RED.
- Raw recording plus no absolutization: the e2e test went RED (`app` accepted).
- Consistency guard disabled: its test went RED.

### CR-03: `..` spellings made the glob rule fail open
**Files modified:** `crates/nono-cli/src/deny_model.rs`
**Commit:** 6f697623
**Applied fix:**
- `has_dot_components`: the `matches_with` and `may_match_under_dir_with` checks answer "matches" for any candidate containing `.`/`..`. A dotted original-prefix base is skipped, because its component count misreads the candidate; the canonical root decides instead.
- `validate_deny_overlaps` refuses a hop spelling that still carries a dot under every deny, literal and glob alike. This only happens on Unix, where `..` after a link is physical.

**Tests:**
- `glob_predicates_fail_closed_on_dot_candidates`
- `glob_match_ignores_dotted_original_prefix_base` (Windows)
- `relative_link_target_chain_refuses_under_both_mirrors` (the review repro; non-verbatim spellings; Windows symlink created on this host)
- `dot_after_link_spelling_refuses_under_both_mirrors` (Unix)

**Perturbations:**
- Matcher dot check removed: RED.
- Base skip removed: RED.
- All three layers reverted (round-2 behaviour): the review's `literal=true glob=false` came back, RED.
- Unix dot refusal removed, run under `cross test` linux-gnu: RED.

### CR-04: Glob deny matches reachable through a link inside the root
**Files modified:** `crates/nono-cli/src/policy.rs`, `crates/nono-cli/src/deny_model.rs`, `crates/nono-cli/tests/deny_overlap_run.rs`
**Commits:** 98073b0f, plus follow-up c1497fa4. The follow-up updates the Unix-only test `glob_deny_does_not_follow_links`, which asserted the CR-04 fail-open itself; it was found by `cross test`.
**Status:** fixed: requires human verification (new glob-derivation logic)
**Applied fix (refuse, matching the literal deny):**
- `walk_glob_matches` now also returns the non-matching links it meets.
- `glob_states_after` (an NFA over `*`/`**`) decides whether a match can pass through a link.
- For each such link, its canonical target plus the rest of the pattern is expanded exactly like an entry:
  - existing matches are denied literally;
  - a derived `GlobDenyRoot` is recorded, with a new `via_link` field that is named in the refusal;
  - links under derived roots are followed too;
  - a literal rest of the pattern is denied literally.
- Limits and edge cases:
  - each `(target, rest)` pair is expanded once, so cycles terminate;
  - more than 40 derived roots refuses;
  - a dangling link is extended to where it points;
  - a target name containing `*` refuses.

**Tests:**
- `glob_deny_extends_through_dir_link_under_root` (the review repro; the literal mirror agrees)
- `glob_deny_link_extension_rules`
- `glob_deny_link_extension_is_bounded`
- e2e `run_grant_of_link_target_under_glob_root_fails_closed` (glob and literal profiles)

**Perturbation:** with link extension disabled, 3 unit tests and the e2e test went RED.

### WR-01: An expanded `*` moved the glob root
**Files modified:** `crates/nono-cli/src/policy.rs`
**Commit:** c1bf455e
**Applied fix:** a glob entry whose expansion adds a `*` that the raw entry did not write is refused, with a message naming the expansion. The doc comment now matches what the code does.
**Test:** `glob_entry_expansion_adding_wildcards_refuses`.
**Perturbation:** check disabled, RED.

### WR-02: The regression tests did not vary spelling
**Files modified:** `crates/nono-cli/src/policy.rs` (plus the path.rs assertions in 9b1e17f1)
**Commit:** 69366742
**Applied fix:** `spelling_class_mirror_table_literal_equals_glob` asserts literal == glob == refuses for these spellings:
- canonical and non-canonical
- relative `app`, `./app`, `../Region/app` (under ENV_LOCK, with the cwd restored)
- `..` through a link, and `..` after the hop
- ASCII and non-ASCII case (Windows)
- 8.3 (Windows; skipped with a message if no short name exists)
- a relative-link-target chain

It also has 2 negative rows, and it collects every diverging row before asserting.
**Perturbations:**
- CR-01 reverted: the non-ASCII and 8.3 rows went RED.
- Round-2 behaviour: relative, dot-relative, parent-relative, `..`-through-link (`literal=true glob=false`) and 8.3 rows went RED.

## Deferred Issues

### IN-01: The overlap remedy text does not name the deny source
**Reason:** deferred by operator scope.

## New finding (not fixed; operator decision)

**Literal directory deny with a link inside it.** A literal deny of a directory D that contains a link `D/app -> other/app` does not refuse a grant of `other/app`. That target is reachable at `D/app`. This was confirmed by probe on this host: `refused=false`. It is the literal-side mirror of CR-04 and predates this round.

After CR-04 the glob side now refuses this shape and the literal side does not. The two mirrors therefore diverge here, in the stricter direction only.

Fixing it means walking every literal deny directory for links at launch, including built-in group denies. That has a launch-cost and availability impact, so it is a design decision.

## Final Gates

The cross-target lint gates were run at HEAD 69366742. c1497fa4 changes only a `#[cfg(unix)]` test, and it was re-verified by `cross test` and host clippy.

**Formatting and lint (host):**
- `cargo fmt --all -- --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: exit 0.

**Cross-target lint:**
- `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: exit 0. Docker Desktop was started for this.
- `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset): exit 0.

**Host tests:**
- `cargo test -p nono-sandbox-cli --bin nono`: the 9 known baseline failures only, and 2241+ passed.
  - One run under heavy load also failed `output::tests::attestation_downgrade_banner_cold_vs_warm_dedup_marker_latency`. It is a latency test and passed when rerun alone.
- `--bin nono-agentd`: 188 passed.
- `--test deny_overlap_run`: 8 passed.
- `-p nono-sandbox --lib`: 992 passed.

**Linux tests (cross test, linux-gnu):**
- `path::`: 26 passed.
- `deny_model::`: 33 passed, run before CR-04/WR-02.
- At c1497fa4, `--bin nono` filtered on `glob_deny`, `spelling_class`, `deny_model::` and `every_profile_deny`: 56 passed, 0 failed.

**Not run:** the Linux `deny_overlap_run` e2e tests, because the cross container does not run Landlock.

---

_Fixed: 2026-10-21_
_Fixer: Claude (gsd-code-fixer)_
_Iteration: 3_
