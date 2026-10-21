---
phase: 126-path-semantics-adaptations
reviewed: 2026-10-21T12:00:00Z
depth: standard
scope: "git diff c0e918ec..6295ec31 -- crates/ docs/ (fix commits 96653dee..3d551268)"
files_reviewed: 11
files_reviewed_list:
  - crates/nono-cli/src/deny_model.rs
  - crates/nono-cli/src/query_ext.rs
  - crates/nono-cli/src/validated_caps.rs
  - crates/nono-cli/src/policy.rs
  - crates/nono-cli/src/sandbox_prepare.rs
  - crates/nono-cli/src/profile/mod.rs
  - crates/nono-cli/src/exec_strategy_windows/mod.rs
  - crates/nono-cli/src/agent_cli.rs
  - crates/nono-cli/tests/deny_overlap_run.rs
  - crates/nono/src/path.rs
  - docs/cli/features/profile-authoring.mdx
findings:
  critical: 0
  warning: 3
  info: 7
  total: 10
status: issues_found
---

# Phase 126: Code Review Report (Round 2: fix verification)

**Reviewed:** 2026-10-21
**Depth:** standard, plus class/mirror tracing for each original finding
**Files Reviewed:** 11
**Status:** issues_found

## Summary

I re-reviewed only the round-1 fix commits (96653dee..3d551268), and checked each original finding against the whole class it belongs to, not just the cited call site.

**What holds up:**

- **CR-01.** `grant_overlaps_deny` is now bidirectional for directories, and `query_ext` delegates to it, so there is one rule.
  - Every production grant/deny comparison either goes through it or is a different predicate on purpose (query-path-is-denied, protected roots). That covers `validate_deny_overlaps`, `find_denied_user_grants`, `grant_target_overlaps_deny` and the Linux sweep.
  - The daemon (`agent_daemon/mod.rs:353`), the manifest (`sandbox_prepare.rs:510`) and the profile/CLI paths (`sandbox_prepare.rs:822`, `capability_ext.rs:1307`) all reach the same check.
  - I cross-checked every built-in allow against every built-in deny. No Linux or Windows built-in profile is newly refused; the only overlaps are macOS-only keychain entries, which the refuse path skips.
- **CR-03.** The drop now happens inside `enforce_deny_within_allow`, so every `revalidate_*` path gets it. `remove_exact_file_caps_for_paths` only drops non-user-intent file caps (`capability.rs:1449-1458`), so user grants are still refused rather than silently dropped. The source exemption is gone.
- **WR-03.** The Windows backend's comparisons all route through `crate::path::paths_start_with` (`sandbox/windows.rs:421-423`), so the lexical `..` rule is shared. Because Win32 resolves `..` lexically *before* reparse traversal, the new semantics match the OS for non-verbatim paths. For verbatim paths the new rule only errs toward more overlap / less coverage (IN-03).
- **WR-05** has a single call site (`exec_strategy_windows/mod.rs:557`). A `*` component can never satisfy `covers_path`, so the view can now only under-approve.
- **WR-07** fails closed in all three branches.
- Every fix has a test that goes RED when the fix is reverted, with one partial exception noted in IN-07.

**What does not hold up:**

1. CR-02's new directory rule is applied only to the grant's resolved location. Link-hop locations of directory grants still use the narrow point-match rule (WR-01).
2. The widened refusals (CR-01, CR-02) cannot be resolved with `bypass_protection` short of lifting the whole parent deny. The refusal text and the parity contract still tell users that bypass will work (WR-02).
3. The WR-01 fix added a second metacharacter gate *after* `$WORKDIR`/`$HOME`/env expansion. It contradicts the documented "raw, pre-expansion" rule and refuses legitimate profiles and manifests whose working directory or env-var value contains `[ ] { }` (WR-03).

None of these is a new fail-open on the primary resolved-path check. I therefore did not classify any as BLOCKER. WR-01 is the closest: it is a class gap in a security predicate.

## Warnings

### WR-01: CR-02's "directory inside a glob root" rule is not applied to link-hop locations of directory grants

**File:** `crates/nono-cli/src/deny_model.rs:310-317, 363-370`

**Issue:** `validate_deny_overlaps` treats every link hop as point-like (`point_like = cap.is_file || via.is_some()`), and for globs point-like locations use `glob.matches(loc)`. A *directory* grant whose original spelling crosses a link inside a glob root therefore gets only the "does the link name itself match" test. It does not get the new `may_match_under_dir` test.

Concrete case: deny `/p/*/secrets/*.key`, and the user grants `/p/app`, where `/p/app` is a symlink or junction to `/q/app`.
- The resolved location `/q/app` is outside the root, so it is not refused.
- The hop `/p/app` goes through `matches("/p/app")`. `app` does not match `*/secrets/*.key`, so it is not refused either.
- The child can open `/p/app/secrets/new.key`, a path that matches the glob, both at launch and mid-session. The expansion walk does not follow links, so existing matches through the link were never made literal either.

This is the same class CR-02 closed for the resolved location. It is also inconsistent with the literal-deny handling in the same loop, where a hop located under a deny refuses (D-13), so link spellings *are* treated as covered there. Two rules now exist for one condition: "a directory reachable at a location inside the glob root".

**Fix:** Classify hop locations of directory grants with the directory rule, and keep the point rule only for file grants:
```rust
let covers = if cap.is_file {
    glob.matches(loc)
} else if via.is_some() {
    // a link to a directory exposes its whole subtree at `loc`
    glob.matches(loc) || glob.may_match_under_dir(loc)
} else {
    glob.may_match_under_dir(loc)
};
```
Add a unix test: deny `root/*/secrets/*.key`, a dir grant through `root/app -> other/app`, and assert refusal. Prove it with the perturbation of reverting to `glob.matches(loc)`. If the operator decides link-reached paths are deliberately outside glob semantics (the expansion walk is link-non-following), record that as a decision and document it next to D-13. The code should not stay silently inconsistent with the literal-deny hop rule.

### WR-02: Widened refusals (CR-01/CR-02) have no narrow remedy, and the refusal text recommends one that does not work

**File:**
- `crates/nono-cli/src/deny_model.rs:343-351` (new "covers allowed directory" branch)
- `crates/nono-cli/src/deny_model.rs:423-430` (Windows footer: "or lift the deny with bypass_protection")
- `crates/nono-cli/src/policy.rs:1489-1534, 1578-1590` (`apply_deny_overrides`)
- `docs/cli/development/windows-filesystem-parity-contract.mdx:47-50`

**Issue:** Take a Linux/Windows user grant `--allow ~/.docker/cli-plugins` while `deny_credentials` denies `~/.docker`. This launched before the fix and is now refused.

Neither bypass form resolves it:
- `--bypass-protection ~/.docker/cli-plugins` passes the grant-coverage check. But `retain_paths` only removes denies *at or under* the override, and it deliberately never removes the broader `~/.docker` (`policy.rs:1578-1585`). The refusal stands.
- `--bypass-protection ~/.docker` hard-errors with "has no matching grant". The coverage check is `paths_start_with(&canonical, &cap.resolved)`, which needs a grant that *contains* `~/.docker`, and a grant inside it does not count (`policy.rs:1496-1498, 1528-1533`).

The only ways out are to grant the whole `~/.docker` too, or to exclude the deny group. Both are broader than what the user asked for, which defeats least privilege.

The same applies to CR-02: a directory inside a glob root cannot be lifted, because `retain_glob_roots` only lifts roots under the override.

On macOS the subpath bypass works (Seatbelt allow rules for the subpath), so the cross-platform UX now diverges.

The Windows refusal footer and the parity contract ("The user resolves a refusal ... by lifting the deny with ... `bypass_protection`") are now wrong for the new conflict kind. This is not a fail-open; it is an unresolvable fail-closed with misleading guidance.

**Fix:** Pick one and test it:
- **(a)** On Linux/Windows, accept a bypass of deny `D` when user-intent grants exist strictly inside `D`, and have it lift `D`. Landlock and the Windows allow-list then grant only the inner subtree, so effective access stays exactly what the user granted. Keep the macOS coverage rule as it is.
- **(b)** Keep refusing, but make the "covers allowed directory" and glob-inside-root messages say explicitly that the deny cannot be partially lifted and must be bypassed as a whole (naming `D`) or the group excluded. Correct the parity contract to match.

Either way, add a test that drives `apply_deny_overrides` + `validate_deny_overlaps` for a directory grant inside a denied directory.

### WR-03: The WR-01 metacharacter gate also runs post-expansion, refusing legitimate `$WORKDIR`/`$HOME`/env paths containing `[ ] { }`

**File:** `crates/nono-cli/src/policy.rs:810-819`; callers `crates/nono-cli/src/capability_ext.rs:1145-1153` (profile `policy.add_deny_access`, after `expand_profile_path` = `expand_env_vars` + `expand_vars`) and `crates/nono-cli/src/sandbox_prepare.rs:489-507` (manifest deny, after `expand_vars`)

**Issue:** `deny_body_has_rejected_meta(path_str)` was placed at the top of `add_deny_entry_inner` as "one gate for every deny source". Two of its three callers pass an **already-expanded** string. Only the group caller (`policy.rs:538`) passes raw `~/...`.

So a profile deny `$WORKDIR/.env` run from `C:\src\proj [v2]` or `/home/u/{tmp}/repo` is refused with "only '*' and '**' are supported glob wildcards". That message names a path the user never wrote as a glob. The same happens for any env var whose value contains `[`, `]`, `{` or `}`. `{` and `}` are legal in Windows user names, so `$HOME`-based entries are affected too.

This directly contradicts the rule the same commit wrote in `sandbox_prepare.rs:462-464`: "before expansion, so an expanded home is not re-judged". The pre-expansion `validate_raw_path_entry` and the post-expansion `add_deny_entry_inner` gate are therefore two different rules for one condition, which is the mirror-drift pattern this project keeps hitting.

The D-09 re-check in the same function already learned this lesson: it exempts `ShortName` post-expansion for exactly this reason (`policy.rs:824-836`). The new meta gate has no equivalent.

It fails closed, so this is not a security defect. It is a regression for legitimate setups. No built-in profile uses `add_deny_access`, so built-ins are unaffected.

**Fix:** Judge the raw entry only, and do it in one place:
- Move the `?[]{}` check to the raw-entry ingest points. Profile load already does this in `validate_path_pattern_entries`; the manifest does it in `validate_raw_path_entry`; for groups, check the raw group entry inside `add_deny_entry` before `expand_path`.
- Alternatively, give `add_deny_entry_inner` a `raw: &str` parameter distinct from the expanded pattern.

Then decide `is_glob` from the raw entry as well. Today `path_str.contains('*')` on the expanded string also mis-classifies a `$WORKDIR` that contains `*`, which is legal on Unix.

Add a test where the expanded workdir contains `[x]` and the raw deny is `$WORKDIR/.env`, and assert the launch is accepted.

## Info

### IN-01: Docs and refusal header text were not updated for the new rules

**File:** `docs/cli/development/windows-filesystem-parity-contract.mdx:47-48`; `crates/nono-cli/src/deny_model.rs:416-418`
**Issue:**
- The parity contract still lists only "deny under an allowed directory" and "file grant inside a deny". It omits CR-01 (an allowed directory inside a denied directory refuses).
- It still says only "Group-sourced" exact file grants are dropped. CR-03 now also drops `System` grants, on every revalidate path.
- The Linux header "N deny rule(s) cannot apply under an allowed parent directory" is wrong for the new "covers allowed directory" conflicts.

**Fix:** Add the bidirectional rule and the System drop to the contract. Reword the header to "conflict with an allowed path", as Windows already does.

### IN-02: WR-07 fail-closed on an unsplittable pattern is global, not scoped to the root

**File:** `crates/nono-cli/src/deny_model.rs:180-185`
**Issue:** When `split_literal_prefix` returns `None`, `matches_with` returns `true` for *every* candidate, including paths nowhere near the root. Every file grant and every link hop on the system would then refuse, under a message blaming the glob. The test `root_matching_fails_closed_on_bad_pattern` only probes candidates under the root, so it cannot see this. This is unreachable through `add_deny_entry_inner`, but `DenySet::from_parts` is public.
**Fix:** Either reject such a `GlobDenyRoot` at construction (fallible constructor, as the original WR-07 fix suggested), or scope the fail-closed answer to `paths_start_with(candidate, &self.root)`.

### IN-03: WR-03 lexical `..` resolution is not mirrored by `normal_component_count`/`relative_after`, and it differs from the OS for verbatim paths

**File:** `crates/nono/src/path.rs:118-147`; `crates/nono-cli/src/deny_model.rs:133-157, 191-206, 241`
**Issue:**
- `paths_start_with` now resolves `..`, but the `skip` count used to build the glob-relative path still counts raw `Normal` components. A base containing `..` (the `original` prefix in `matches_with`) yields a wrong relative path, which can produce false positives or negatives on that base.
  - The canonical `root` base runs first and is normally `..`-free, so this is latent.
- `\\?\` paths are passed to NT unnormalized, so `\\?\C:\a\..\b` is not the OS's `C:\b`. The new rule errs toward more overlap in deny contexts, and the command-argument validator stays within policy either way.
- Win32 also trims trailing dots and spaces from the final segment. The doc comment's "as Win32 path normalization does" overstates the parity.

**Fix:** Count components on the normalized form (or refuse `..` in glob prefixes), and narrow the doc-comment claim.

### IN-04: Daemon deny-entry metacharacter set drifts from the CLI's D-11 set

**File:** `crates/nono-cli/src/agent_daemon/deny_groups.rs:27, 110`
**Issue:** The daemon rejects `* ? [ ] {` but not `}`, and it does not strip a `\\?\` prefix first, so a verbatim deny entry is refused by the daemon but accepted by the CLI. This predates the fixes, but it is a mirror of the WR-01 gate that the fix did not align. There is no built-in data impact.
**Fix:** Share one `deny_body_has_rejected_meta` / `strip_verbatim_text` between `policy.rs` and `deny_groups.rs`. `deny_model.rs` is already `#[path]`-included by the daemon, so it is a natural home.

### IN-05: D-18 allow-field list still omits the `filesystem.unix_socket*` grant fields

**File:** `crates/nono-cli/src/profile/mod.rs:1826-1840`
**Issue:** `unix_socket`, `unix_socket_bind`, `unix_socket_dir*` and `unix_socket_subtree*` (`profile/mod.rs:631-656`) are path grants, and some imply parent-directory grants. A `*` in them is a silent literal. The docs say "any allow field".
**Fix:** Add them to `allow_fields`, or document the exclusion.

### IN-06: The CR-03 mint-time drop is silent

**File:** `crates/nono-cli/src/validated_caps.rs:39`
**Issue:** `remove_exact_file_caps_for_paths` returns a count, which is discarded. A trust-verified instruction file that vanishes on a revalidate path leaves no trace, which makes "why can't the agent read X" undiagnosable. CLAUDE.md asks that security-relevant behaviour be explicit and auditable.
**Fix:** `let n = caps.remove_exact_file_caps_for_paths(..); if n > 0 { tracing::debug!(...) }`.

### IN-07: Test gaps (all are reliability notes, not missing coverage)

**Issue:**
- `revalidate_never_grants_system_file_equal_to_deny` (`validated_caps.rs:155-180`) goes RED only when *both* the drop and the exemption-removal are reverted. Reverting only the drop still passes, via refusal. That is acceptable, because refusal is fail-closed, but the commit message claims a single-fix perturbation.
- `dir_grant_inside_denied_dir_conflicts` (`deny_model.rs:633-644`) asserts only `contains("keys")`, not the new "covers allowed directory" classification.
- The WR-01 end-to-end test was not run on Linux (no Landlock in the container), per the fix report.

**Fix:** Optionally assert the conflict-kind text, and add a drop-only perturbation assertion such as `res.is_ok() && !granted` for the System case.

---

_Reviewed: 2026-10-21_
_Reviewer: Claude (gsd-code-reviewer)_
_Depth: standard (fix-commit scope, class/mirror tracing)_
