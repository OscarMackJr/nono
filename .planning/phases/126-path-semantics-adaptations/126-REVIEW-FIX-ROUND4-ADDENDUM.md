---
phase: 126-path-semantics-adaptations
fixed_at: 2026-10-22T00:00:00Z
review_path: .planning/phases/126-path-semantics-adaptations/126-REVIEW-ROUND4.md
iteration: 4
supplements: .planning/phases/126-path-semantics-adaptations/126-REVIEW-FIX-ROUND4.md
findings_in_scope: 4
fixed: 4
skipped: 0
deferred: 2
final_head: 0956cf1b
status: all_fixed
---

# Phase 126: Code Review Fix Report (Round 4 Addendum)

**Fixed at:** 2026-10-22
**Source review:** .planning/phases/126-path-semantics-adaptations/126-REVIEW-ROUND4.md
**Supplements:** 126-REVIEW-FIX-ROUND4.md (CR-01, WR-02, WR-05, WR-06, WR-07; final HEAD 60bf200c)

**Summary:**
- Findings in scope: 4 (WR-03, IN-01, IN-02, IN-03), which the main round-4 report left out of scope
- Fixed: 4
- Skipped: 0
- Still deferred by the operator: 2 (WR-01, WR-04; todo `20261021-deny-link-scope-and-label-toctou.md`)

Work was done on the main checkout (`milestone/v2.13-carryforward-closeout`). Each perturbation backed the file up to the scratchpad, perturbed it, showed the test RED, then copied the backup back. `git checkout` and `git restore` were not used on `crates/`. WR-05 was confirmed active at the start (`let rest = match last_parent {` in `crates/nono/src/path.rs`; the 4df47f0f perturbation is gone).

## Fixed Issues

### WR-03: The link walk's divergence guard compared against its own normalized start
**Files modified:** `crates/nono/src/path.rs`
**Commit:** 5039d7be
**Status:** fixed
**Applied fix:**
- `collect_link_hops_with` compared the walk's end with `canonical(&start)`. On Windows, `start` is the Win32-normalized form from `os_walk_form`. That form can name a different object than a verbatim input: `\\?\D\lnk.` (a junction) versus `D\lnk` (a plain directory). In that case the walk followed the plain directory, found no hop, and passed.
- The guard now compares with `canonical(path)`, the caller's own spelling, so a divergence fails closed with "diverged".

**Test:** `link_hops_verbatim_trailing_dot_divergence_fails_closed` (Windows). The fixture renames a junction to the verbatim trailing-dot name and creates a plain `lnk` directory beside it.
- RED before the fix (empty hop list, `Ok`).
- GREEN after the fix.

### IN-01: The CR-05 class guard could not see keys under nullable sections or deny lists without "deny" in their name
**Files modified:** `crates/nono-cli/src/capability_ext.rs`
**Commit:** 695c0805
**Status:** fixed (test-only)
**Applied fix:**
- The guard now walks the embedded profile JSON schema (`schema_array_keys`). It follows `$ref`, `anyOf`/`oneOf`/`allOf` and `additionalProperties`. Previously it serialized `Profile::default()`.
- Every array key must be one of:
  - a wired `profile_deny_sources` key (`filesystem.deny`, `policy.add_deny_access`);
  - an entry, with a reason, in the exhaustive table `PROFILE_ARRAY_KEYS_NOT_PATH_DENIES`, which covers 59 keys.
- Stale table entries also fail. The walk must find at least 50 keys, so a broken walk cannot pass by finding nothing.

**Tests:**
- `profile_schema_deny_keys_are_all_classified`.
- `profile_schema_guard_flags_unnamed_deny_in_nullable_section`: a synthetic `never_grant` array behind a nullable `$ref` is reported as unclassified.

**Perturbation:** dropping `filesystem.write_file` from the table turns the guard RED, naming exactly that key.

### IN-02: Lost line continuation in the Linux glob-deny warning
**Files modified:** `crates/nono-cli/src/policy.rs`
**Commit:** 940fe662
**Status:** fixed
**Applied fix:** the trailing `\` was restored, so the warning reads "files created after launch" without the run of spaces. No other string in the touched files has the same defect.

### IN-03: bypass_protection left link-derived glob denies in place
**Files modified:** `crates/nono-cli/src/deny_model.rs`, `crates/nono-cli/src/policy.rs`
**Commit:** 0956cf1b
**Status:** fixed: requires human verification (changes which denies a bypass lifts)
**Applied fix:**
- New `LinkProvenance { primary_root, links }`. Each R3 CR-04 derived glob root, and each literal deny of an existing match found through a link, records where it came from: the primary glob root plus the chain of links followed, including nested links.
- `apply_deny_overrides` calls `DenySet::lift_link_derived`. A bypass that covers the primary root, or any link in the chain, lifts the derived entries.
- What stays denied:
  - A derived root is removed only when every push of it is lifted.
  - A derived literal loses only its own occurrence, so the same path denied by an explicit entry or by an unlifted derivation stays denied.
  - On macOS, the derived literals already emitted Seatbelt deny rules, which a bypass does not retract. They stay in the set (fail closed), and a warning names them.

**Test:** `bypass_lifts_link_derived_glob_denies`.
- Bypassing `proj` or `proj/app` lifts the derived roots. It also lifts the literal `other/app/secrets/a.key`, except on macOS.
- An unrelated bypass lifts nothing.
- An explicit duplicate deny survives.

**Perturbations (both RED):**
- `lifted_by` forced to `false`.
- Removing every occurrence of a literal instead of one.

## Pre-existing Linux failure (not caused by this addendum)

`capability_ext::tests::test_from_profile_policy_add_deny_access_removes_symlinked_file_grant` fails under `cross test` (linux-gnu) with:

> Landlock deny-overlap is not enforceable on Linux… deny '/tmp/…/real_gitconfig' covers granted path '/tmp/…/real_gitconfig' (source: profile)

**Base check:** the same test, run alone in a detached worktree at base **a12c6f58** (before any addendum commit), fails identically (EXIT=101).
**Likely cause:** the test predates the Linux fail-closed deny-overlap validation and expects the old remove-the-grant behaviour. The test needs an operator decision: update its expectation to the refusal, or remove it. It was left unchanged.

## Final Gates (HEAD 0956cf1b)

**Formatting and host lint:**
- `cargo fmt --all -- --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` (Windows host): exit 0.

**Cross-target lint:**
- `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: exit 0.
- `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset): exit 0.
- Both were run on the same crate content as 0956cf1b, before the commit.

**Host tests (Windows):**
- `-p nono-sandbox-cli --bin nono`: all failures are the known baseline or host-gated (audit_session, config::tests, profile_cmd, and labels_guard `non_owned_path_with_a_foreign_label…`, which needs SeRestorePrivilege).
- `deny_model::` and `policy::`: 219 passed.
- `-p nono-sandbox --lib path::`: the new WR-03 test passed.

**Linux tests (cross test, linux-gnu):**
- `-p nono-sandbox --lib path::`: 26 passed.
- `--bin nono` filtered on `deny_model::`, `policy::` and `capability_ext::`: 289 passed, 1 failed (the pre-existing failure above), 1 ignored.

**Not run:** the Linux `deny_overlap_run` e2e tests, because the cross container has no Landlock.

---

_Fixed: 2026-10-22_
_Fixer: Claude (nono-28 session)_
_Iteration: 4 (addendum)_
