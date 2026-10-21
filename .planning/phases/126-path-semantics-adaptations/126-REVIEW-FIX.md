---
phase: 126-path-semantics-adaptations
fixed_at: 2026-10-21T10:46:00Z
review_path: .planning/phases/126-path-semantics-adaptations/126-REVIEW.md
iteration: 1
findings_in_scope: 11
fixed: 11
skipped: 0
deferred: 7
status: all_fixed
---

# Phase 126: Code Review Fix Report

**Fixed at:** 2026-10-21
**Source review:** .planning/phases/126-path-semantics-adaptations/126-REVIEW.md
**Iteration:** 1

**Summary:**
- Findings in scope: 11 (operator-defined scope: CR-01, CR-02, CR-03, WR-01, WR-02, WR-03, WR-05, WR-07, IN-01, IN-02, IN-06)
- Fixed: 11
- Skipped: 0
- Deferred by operator scope: 7 (WR-04, WR-06, WR-08, IN-03, IN-04, IN-05, IN-07)

Every fix has a test that goes RED under a perturbation of the fix. Each perturbation was applied to a backed-up copy of the file, shown RED, and then reverted by copying the backup back. `git checkout` / `git restore` were not used on `crates/`.

## Fixed Issues

### CR-01: A directory grant inside a denied directory is never refused

**Files modified:** `crates/nono-cli/src/deny_model.rs`, `crates/nono-cli/src/query_ext.rs`, `crates/nono-cli/src/policy.rs`
**Commit:** 96653dee
**Status:** fixed: requires human verification (classification-rule change)
**Applied fix:**
- `grant_overlaps_deny` now treats a directory grant as overlapping in both directions: the deny at or under the grant, or the grant at or under the deny. This is the one predicate.
- `query_ext::grant_target_overlaps_deny` now delegates to it (`grant_is_file = false`), so the two mirrors cannot drift apart.
- The refusal names the new case: "deny X covers allowed directory Y".
- The Linux built-in sweep (`test_all_groups_no_deny_within_allow_overlap`) used its own one-way `starts_with`. It now uses the shared predicate.
- The class-agreement test (`deny_matching_sites_agree_on_windows_spellings`) has two new rows that call the predicate in directory mode, one per direction.
- New all-platform mirror test: `grant_target_overlap_agrees_with_launch_predicate_both_directions`.
- New tests: `predicate_dir_grant_inside_deny_overlaps` and `dir_grant_inside_denied_dir_conflicts`.
- In `shared_predicate_agreement_between_refuse_and_report`, the fixture `(secrets dir, deny a)` was expected to be `false`, which encoded the bug. It is now expected to be `true`.

**Built-in sweeps re-run with the widened predicate:**
- Windows `test_all_groups_no_deny_within_allow_overlap_windows`: green on the host.
- Linux `test_all_groups_no_deny_within_allow_overlap`: green on the host and under `cross test --target x86_64-unknown-linux-gnu`.

No built-in policy data tripped the wider rule, so `policy.json` is untouched and no operator decision is needed.

**Perturbation:** the predicate reverted to one-way made 5 tests RED: `dir_grant_inside_denied_dir_conflicts`, `predicate_dir_grant_inside_deny_overlaps`, `grant_target_overlap_agrees_...`, `shared_predicate_agreement_...` and `deny_matching_sites_agree_on_windows_spellings`.

**Open (from the review):** with the wider predicate, the macOS `find_denied_user_grants` report now also lists a user directory grant inside a denied directory. On macOS that grant really is ineffective, because the Seatbelt deny wins, so reporting it is correct.

### CR-02: Single-`*` multi-segment glob denies do not refuse directory grants inside the root

**Files modified:** `crates/nono-cli/src/deny_model.rs`, `docs/cli/features/profile-authoring.mdx`
**Commit:** d1c8482b
**Status:** fixed: requires human verification (logic rule)
**Applied fix:** new method `GlobDenyRoot::may_match_under_dir(_with)`. It answers conservatively whether a directory grant could expose a match:
- A directory at or above the glob root always refuses.
- A directory strictly inside the root refuses unless it is provably safe.
- An unparseable pattern refuses.

A directory inside the root is provably safe only when the pattern has no `**` and either:
- the pattern has fewer segments below the root than the directory's depth, or
- it has the same number of segments and the directory itself does not match.

`validate_deny_overlaps` uses this rule instead of the old `**`-only rule. The doc comment and the profile-authoring "Glob Deny Entries" bullet were updated, with a `proj\*\secrets\*.key` example.

**Tests:**
- `glob_root_multi_segment_single_star_refuses_inside_root`: the review's `root/*/secrets/*.key` with grant `root/app` case, plus the too-deep negative.
- `may_match_under_dir_rule_table`.

**Perturbation:** restoring the `**`-only behaviour made both tests RED.

### CR-03: The exact-equal "non-user-intent" exemption fails open on every revalidate path

**Files modified:** `crates/nono-cli/src/deny_model.rs`, `crates/nono-cli/src/validated_caps.rs`
**Commit:** ab7b0127
**Status:** fixed: requires human verification (logic rule)
**Applied fix:** this implements option (a) plus (b) from the review.
- The source-based exemption is gone from `validate_deny_overlaps`. The check now refuses any point-like grant that equals a deny, whatever its source.
- `enforce_deny_within_allow` now runs `caps.remove_exact_file_caps_for_paths(deny.paths())` before the check. The D-22 drop of Group/System exact-equal file grants is therefore part of minting, and runs on every `revalidate_with` / `revalidate_in_place` path.
- A trust-verified `System` read grant equal to a deny is now dropped and never granted.
- Explicit user grants are still kept and refused, as before.
- `finalize_caps` already drops before its own check, so the profile/CLI path behaves as before.

**Tests:**
- `revalidate_never_grants_system_file_equal_to_deny` (validated_caps).
- `file_grant_exact_equal_deny_refuses_for_every_source`. It replaces the test that asserted the exemption.

**Perturbation:** restoring the exemption and removing the mint-time drop made both tests RED.

### WR-01: A `--config` manifest deny skips profile-load syntax validation

**Files modified:** `crates/nono-cli/src/policy.rs`, `crates/nono-cli/src/sandbox_prepare.rs`, `crates/nono-cli/tests/deny_overlap_run.rs`
**Commit:** cd36d558
**Applied fix:**
- `add_deny_entry_inner` now rejects `? [ ] { }` in the raw entry whether or not `*` is present. That one gate covers every deny source: groups, profile and manifest.
- New `policy::validate_raw_path_entry` mirrors the profile-load rules:
  - deny entries: the Windows D-09 syntax rules (8.3 included), plus rejection of `?[]{}`;
  - grants: no glob characters at all (D-18).
- The manifest branch of `sandbox_prepare` calls it on each raw (pre-expansion) grant and deny entry.

**Tests:**
- `deny_entry_rejects_unsupported_meta_without_star`.
- `raw_path_entry_gate_mirrors_profile_rules`.
- End-to-end: `run_config_manifest_with_unsupported_glob_deny_is_refused`. It asserts the refusal names the `id_?sa` entry, so a sandbox failure for some other reason cannot pass it.

**Perturbation:** disabling both gates made the e2e test and the unit test RED.

**Note:** the manifest JSON schema (`FsDeny.path`) still has no pattern constraint. Load-time validation is the enforcement point.

### WR-02: D-18 is not enforced for `policy.add_allow_*`

**Files modified:** `crates/nono-cli/src/profile/mod.rs`
**Commit:** 2bc8bfd0
**Applied fix:** `policy.add_allow_read`, `add_allow_write` and `add_allow_readwrite` were added to `allow_fields`. The error now names the full field path (for example `policy.add_allow_read entry ...`). `path_pattern_rejects_allow_side_globs_in_every_allow_field` now covers the three policy fields and asserts the field is named. Built-in profiles still pass (`path_pattern_builtin_policy_data_passes_windows_rules`).

**Perturbation:** limiting the loop to the original 6 fields made the test RED.

### WR-03: `paths_start_with` treats `..` as a normal component

**Files modified:** `crates/nono/src/path.rs`
**Commit:** 15184324
**Status:** fixed: requires human verification (comparison semantics)
**Applied fix:** on Windows, `normalize_verbatim` now resolves `..` lexically the way Win32 `GetFullPathNameW` does:
- It pops the previous normal component and never climbs above the root.
- A rootless path (relative, or drive-relative `C:..`) keeps a `..` it cannot pop.

The doc comment was updated. Unix behaviour is unchanged (`Path::starts_with`); lexical `..` resolution is not valid there because of symlinks.

**Test:** `paths_start_with_resolves_parent_dir_lexically` covers:
- `C:\work\..\Users\X\.ssh\id_rsa` is no longer under `C:\work`;
- the path cannot climb above the root;
- a deny spelled with `..` matches a canonical grant;
- `paths_eq`.

**Perturbation:** the old push-`..` behaviour made the test RED. The full nono-sandbox lib suite passes: 988 tests.

### WR-05: The lossy validator view can make an out-of-policy argument look allowed

**Files modified:** `crates/nono-cli/src/exec_strategy_windows/mod.rs`, `.planning/phases/126-path-semantics-adaptations/126-06-SUMMARY.md`
**Commit:** d81564ac
**Applied fix:**
- New `argument_validation_view` builds the validator's text view by decoding UTF-16 and rendering each lone surrogate as `*`. `*` never matches a real path component, so a surrogate can only make an argument look less allowed.
- The false comment was replaced.
- A correction line was added under the 126-06 SUMMARY residual record.

**Tests:**
- `lone_surrogate_cannot_alias_a_granted_replacement_char_name`: a real directory named U+FFFD is granted, and the argument is `<base>\<D800>\x`.
- `valid_unicode_arguments_are_unchanged`.

**Perturbation:** the old U+FFFD rendering made the test RED. Even with the view assertion removed, the validator accepted the out-of-policy argument, which confirms the review's bypass was real.

### WR-07: `GlobDenyRoot::matches_with` fails open

**Files modified:** `crates/nono-cli/src/deny_model.rs`
**Commit:** 4a591535
**Applied fix:** `matches_with` now answers "matches" (fail closed) in three cases:
- the pattern cannot be split;
- the remainder cannot be compiled;
- a candidate under the root has a non-UTF-8 component.

I chose this over storing a compiled matcher in `GlobDenyRoot`. Storing it would change a public struct with derived `PartialEq`/`Eq` and its constructors; failing closed in the predicate meets the requirement with a smaller blast radius. The expansion consistency check in `add_deny_entry_inner` is unaffected, because the walk already refuses non-UTF-8 names.

**Tests:** `root_matching_fails_closed_on_bad_pattern` and `root_matching_fails_closed_on_non_utf8_candidate` (separate unix and windows non-UTF-8 constructions).

**Perturbation:** reverting all three returns to `false` made both tests RED.

### IN-01: User-facing error strings were mangled (lost `\` continuations)

**Files modified:** `crates/nono-cli/src/deny_model.rs`, `crates/nono-cli/src/agent_cli.rs`
**Commit:** 39d94a07 (shared with IN-02)
**Applied fix:**
- Restored the `\n\` continuations in both `overlap_message` variants.
- Restored `.join("\n")` and the `more` fold.
- Restored the glob-conflict line, which now reads "narrow the allow so it cannot expose a path matching the glob" to match CR-02.
- Restored the `agent launch` non-Unicode error.

**Tests:**
- `refusal_text_has_no_whitespace_runs` covers the glob line and the "... and N more" fold, and asserts no whitespace runs and no indented lines.
- `launch_payload_refuses_non_unicode_argv` now also asserts there are no whitespace runs.

**Perturbation:** mangling the glob line, the Windows overlap message, and the agent_cli string each made the corresponding test RED.

### IN-02: Duplicate `#[cfg(test)]` on the agent_cli test module

**Files modified:** `crates/nono-cli/src/agent_cli.rs`
**Commit:** 39d94a07 (shared with IN-01)
**Applied fix:** removed the second `#[cfg(test)]` and restored the blank line after the section rule. This is a cosmetic change, so there is no behavioural test; it is covered by compile, clippy and the agent_cli test run.

### IN-06: Doc lists `\\??\` but the code rejects `\??\`

**Files modified:** `docs/cli/features/profile-authoring.mdx`
**Commit:** 3d551268
**Applied fix:** the device/NT namespace list now reads `\??\`. Doc-only.

## Deferred Issues (operator scope: not fixed)

### WR-04: `normalize_verbatim` is lossy only on the verbatim branch

**File:** `crates/nono/src/path.rs:104-125`
**Reason:** deferred by operator scope. The `to_string_lossy()` verbatim-strip remains: an unpaired-surrogate component in a `\\?\` path compares unequal to its raw non-verbatim spelling. The fix needs a `u16`-level prefix strip and ASCII-fold comparison.

### WR-06: UNC aliases of local paths bypass the overlap check

**File:** `crates/nono/src/path.rs:47-62`; `crates/nono-cli/src/deny_model.rs`
**Reason:** deferred by operator scope; it needs live verification. Whether an ACL or label grant over `\\localhost\C$\...` lands on the real directory is not verified, and refusing loopback UNC grants (or all UNC grants) is a policy decision.

### WR-08: Supervisor-brokered file handles on Windows are not checked against the DenySet

**File:** `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:2292-2305`
**Reason:** deferred by operator scope. The code predates this phase and is outside the phase diff. It should either be wired to the DenySet or recorded as out of scope in the parity contract.

### IN-03: D-17 classifier is public but unused

**File:** `crates/nono/src/path.rs:209-240`
**Reason:** deferred by operator scope (remaining Info item).

### IN-04: The environment block's sort order is not the Windows order

**File:** `crates/nono-cli/src/child_env.rs:87-99`
**Reason:** deferred by operator scope (remaining Info item; pre-existing, moved code).

### IN-05: `matches_with` ignores its `windows` parameter for the original-prefix separator

**File:** `crates/nono-cli/src/deny_model.rs:182-186`
**Reason:** deferred by operator scope (remaining Info item).

### IN-07: `#[allow(dead_code)]` on the nono-agentd include sites

**File:** `crates/nono-cli/src/bin/nono-agentd.rs`
**Reason:** deferred by operator scope (remaining Info item).

## Final Gates

All were run in the isolated worktree at the final fix commit (3d551268).

**Formatting and lint (host):**
- `cargo fmt --all -- --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: exit 0.

**Host tests:**
- `cargo test -p nono-sandbox-cli --bin nono`: 2229 passed, 11 failed, 2 ignored.
  - 9 failures are the known baseline: audit_session ×1, config::tests ×6, labels_guard ×1, profile_cmd short_name ×1.
  - The other 2 (`broker_launch_assigns_child_to_job_object`, `write_deny_low_il_broker_no_pty_prevents_child_write_to_medium_il_file`) are environmental. The fresh worktree had no `target/release/nono-shell-broker.exe`, and a local release build of it fails in `aws-lc-sys` on this host (the known NASM/MSVC issue).
  - With the main checkout's prebuilt broker copied into the worktree's `target/release`, both pass. Neither touches code changed here.
- `cargo test -p nono-sandbox-cli --bin nono-agentd`: 178 passed.
- `cargo test -p nono-sandbox-cli --test deny_overlap_run`: 4 passed.
- `cargo test -p nono-sandbox --lib path::`: 27 passed. The full lib suite also passed: 988.

**Cross-target:**
- `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: exit 0.
- `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset): exit 0.
- `cross test -p nono-sandbox-cli --bin nono --target x86_64-unknown-linux-gnu`, filtered to deny_model, validated_caps, the Linux built-in sweep, shared_predicate, grant_target_overlap, deny_entry_rejects, raw_path_entry, path_pattern and exact_file: 49 passed, 0 failed.

**Not run:** the Linux `deny_overlap_run` integration test. It spawns nono under Landlock, which this Docker container does not run.

---

_Fixed: 2026-10-21_
_Fixer: Claude (gsd-code-fixer)_
_Iteration: 1_
