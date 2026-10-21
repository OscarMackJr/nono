---
phase: 126-path-semantics-adaptations
reviewed: 2026-10-21T09:15:58Z
depth: standard
files_reviewed: 37
files_reviewed_list:
  - crates/nono/src/path.rs
  - crates/nono/src/lib.rs
  - crates/nono/src/capability.rs
  - crates/nono/src/sandbox/windows.rs
  - crates/nono-cli/src/deny_model.rs
  - crates/nono-cli/src/validated_caps.rs
  - crates/nono-cli/src/policy.rs
  - crates/nono-cli/src/sandbox_prepare.rs
  - crates/nono-cli/src/capability_ext.rs
  - crates/nono-cli/src/profile/mod.rs
  - crates/nono-cli/src/child_env.rs
  - crates/nono-cli/src/command_display.rs
  - crates/nono-cli/src/command_runtime.rs
  - crates/nono-cli/src/execution_runtime.rs
  - crates/nono-cli/src/launch_runtime.rs
  - crates/nono-cli/src/exec_strategy.rs
  - crates/nono-cli/src/exec_strategy_windows/launch.rs
  - crates/nono-cli/src/exec_strategy_windows/mod.rs
  - crates/nono-cli/src/exec_strategy_windows/network.rs
  - crates/nono-cli/src/agent_cli.rs
  - crates/nono-cli/src/agent_daemon/deny_groups.rs
  - crates/nono-cli/src/agent_daemon/launch.rs
  - crates/nono-cli/src/agent_daemon/mod.rs
  - crates/nono-cli/src/bin/nono-agentd.rs
  - crates/nono-cli/src/cli.rs
  - crates/nono-cli/src/config/mod.rs
  - crates/nono-cli/src/main.rs
  - crates/nono-cli/src/package_cmd.rs
  - crates/nono-cli/src/profile_cmd.rs
  - crates/nono-cli/src/protected_paths.rs
  - crates/nono-cli/src/proxy_runtime.rs
  - crates/nono-cli/src/query_ext.rs
  - crates/nono-cli/src/why_runtime.rs
  - crates/nono-cli/tests/deny_overlap_run.rs
  - docs/cli/development/windows-filesystem-parity-contract.mdx
  - docs/cli/features/profile-authoring.mdx
  - docs/cli/internals/capability-manifest.mdx
findings:
  critical: 3
  warning: 8
  info: 7
  total: 18
status: issues_found
---

# Phase 126: Code Review Report

**Reviewed:** 2026-10-21T09:15:58Z
**Depth:** standard (phase diff f778d250..HEAD)
**Files Reviewed:** 37
**Status:** issues_found

## Summary

The typestate (`ValidatedCaps`) works as described. Every `LaunchPlan` and `PreparedSandbox` carries minted caps. The manifest branch (F-1) and the daemon path (F-2) now mint through `enforce_deny_within_allow`. Post-mint mutations in `launch_runtime` and `execution_runtime` go through `revalidate_in_place`. I found no `unwrap_or_default` or swallowed `Err` that produces an empty deny set on the launch paths. The daemon resolver fails closed on every malformed input.

The guard is placed correctly, but its **predicate is not wide enough**:

1. `grant_overlaps_deny` only looks in one direction for directory grants. A directory grant strictly inside a denied directory is never flagged on Linux or Windows. The deny is silently defeated, even though the same location reached through a link hop *is* refused. `query_ext` uses a two-way rule for the same condition, and the class test checks the predicate only in file mode, so it cannot see the gap (CR-01).
2. For directory grants inside a glob root, the glob check refuses only when the pattern contains `**`. Single-`*` patterns with more than one segment let files created mid-session through. That contradicts D-10 and the shipped docs (CR-02).
3. The "group/system exact-equal file match is skipped" exemption assumes `remove_exact_file_caps_for_paths` already ran. It never runs on the `revalidate_*` paths, so a post-mint `System` file grant that equals a deny is accepted (CR-03).

There are also lesser predicate and spelling gaps: lexical `..`, lossy verbatim stripping, UNC aliases, and a manifest deny containing `?` silently matching nothing. The docs overstate D-18 (`policy.add_allow_*`).

## Critical Issues

### CR-01: A directory grant inside a denied directory is never refused (deny silently defeated on Linux/Windows)

**File:** `crates/nono-cli/src/deny_model.rs:209-215`, used at `:258-266`; class test `crates/nono-cli/src/policy.rs:3555-3557`
**Issue:** For a directory grant, `grant_overlaps_deny(grant, false, deny)` returns `paths_start_with(deny, grant)`, which is true only when the deny is at or under the grant. The reverse case returns false: grant `~/.ssh/keys` (dir) with deny `~/.ssh` (a group deny, or a literal produced by glob expansion such as `~/.ssh/*` matching the `keys` directory). Nothing else in `validate_deny_overlaps` catches it:
- The glob branch handles only `**`.
- `protected_paths` covers nono's own state roots only.
- `check_sensitive_path` has no launch caller.

On Windows there is no deny ACE, and on Linux Landlock is allow-list only. The child therefore gets access to a subtree of a denied directory, and the launch proceeds silently. This is the #2019 class (a grant defeats `filesystem.deny`), but D-05 was implemented for file grants only.

The inconsistency shows inside this one function. A link-hop location under the deny *is* refused, because hops are treated as `point_like`. The real directory at that same location is not refused. `query_ext::grant_target_overlaps_deny` (`query_ext.rs`) already uses the correct two-way rule for the same condition, so two rules for one condition shipped.

The class-agreement test only exercises `grant_overlaps_deny(query, true, deny)` (file mode), so it is blind to the directory direction by construction. The `test_all_groups_no_deny_within_allow_overlap_windows` sweep inherits the same one-way predicate, so its "0 conflicts" result does not cover built-in allow directories nested inside built-in deny directories.

macOS diverges: Seatbelt's deny wins there, so the same profile denies on macOS and allows on Windows/Linux.
**Fix:**
```rust
pub fn grant_overlaps_deny(grant: &Path, grant_is_file: bool, deny: &Path) -> bool {
    if grant_is_file {
        nono::paths_start_with(grant, deny)
    } else {
        // Deny at/under the allowed dir, OR the allowed dir at/under the deny.
        nono::paths_start_with(deny, grant) || nono::paths_start_with(grant, deny)
    }
}
```
Then:
- Re-run the D-02 Windows sweep and the Linux `test_all_groups_no_deny_within_allow_overlap` with the widened predicate, and fix any built-in data it trips.
- Add `grant_overlaps_deny(query, false, deny)` rows to the class-agreement test.
- Add a `dir_grant_inside_denied_dir_conflicts` test with a perturbation proof.
- Decide whether `find_denied_user_grants` (macOS report) should report this case too.

### CR-02: Single-`*` multi-segment glob denies do not refuse directory grants inside the root (mid-session files slip through)

**File:** `crates/nono-cli/src/deny_model.rs:296-304`; docs `docs/cli/features/profile-authoring.mdx` (Glob Deny Entries, first bullet)
**Issue:** For a directory grant, the glob check refuses only when the grant contains the root, or when the pattern contains `**` and the grant lies inside the root.

Take a deny `C:\Users\X\proj\*\secrets\*.key`. The root is `...\proj` and the remainder is `*\secrets\*.key`. A directory grant `...\proj\app` is inside the root, but the pattern has no `**`, so the launch is not refused. Yet `...\proj\app\secrets\new.key` matches the glob.

A matching file that exists at launch is caught, because it is expanded to a literal. A file created after launch (by the user, a sync client, or any process outside the sandbox) is exposed. D-10 says the root check exists precisely so that "files that match and are created mid-session therefore cannot slip through". The profile-authoring doc repeats that claim, and the doc comment on `validate_deny_overlaps` restricts it to `**`. The test `glob_root_globstar_refuses_inside_root_single_star_does_not` covers only a single-segment remainder (`*.key`), where the narrow rule happens to be correct.
**Fix:** A directory grant G strictly inside the root R must refuse whenever some descendant of G can match the remainder. Conservatively:
```rust
let depth = relative_depth(loc, &glob.root);            // components of G below R
let segs: Vec<&str> = remainder.split(sep).filter(|s| !s.is_empty()).collect();
let inside = nono::paths_start_with(loc, &glob.root) && !nono::paths_eq(loc, &glob.root);
let covers_dir = nono::paths_start_with(&glob.root, loc)
    || (inside && (remainder.contains("**") || segs.len() > depth));
```
For extra precision, the leading `depth` segments can be matched against G's relative components. Add a test for `root/*/secrets/*.key` with grant `root/app`.

### CR-03: The exact-equal "non-user-intent" exemption fails open on every revalidate path

**File:** `crates/nono-cli/src/deny_model.rs:268-276`; reached via `crates/nono-cli/src/validated_caps.rs:51-58` and `crates/nono-cli/src/launch_runtime.rs:631-650`
**Issue:** `validate_deny_overlaps` skips a point-like conflict when the cap is not user intent and equals the deny. Its justification is: "A group-originated exact file match is dropped earlier by remove_exact_file_caps_for_paths". That drop only happens inside `finalize_caps`.

`revalidate_with` / `revalidate_in_place` re-run `validate_deny_overlaps` *without* the drop. `prepare_trust_launch_options` then adds trust-verified files as `CapabilitySource::System` read grants after the mint. A verified file that exactly equals a deny path:
- passes the check,
- is never removed,
- is granted read on Linux/Windows.

More generally, any future post-mint non-user file grant equal to a deny bypasses the check by construction. The exemption is sound only for the specific call site it was written for.
**Fix:** Make the exemption self-contained. Either (a) drop the `continue` and have `enforce_deny_within_allow` / `revalidate_with` first call `caps.remove_exact_file_caps_for_paths(deny.paths())`, so the drop is part of minting; or (b) remove the exemption and refuse. Add a test that adds a `System` file cap equal to a deny via `revalidate_in_place` and asserts that the cap is either refused or absent.

## Warnings

### WR-01: A `--config` manifest deny skips profile-load syntax validation, so `?` / `[` / `{` entries become silent no-op literals

**File:** `crates/nono-cli/src/sandbox_prepare.rs:486-488`, `crates/nono-cli/src/policy.rs:777`
**Issue:** `validate_path_pattern_entries` (D-09/D-11 metacharacter and 8.3 rejection) runs only on profiles. Manifest `filesystem.deny` entries go straight to `add_deny_entry`. That function treats an entry as a glob only if it contains `*`, and re-checks D-09 without the short-name rule and without the `? [ ] { }` rule.

A manifest deny such as `C:\Users\X\.ssh\id_?sa` is therefore pushed as a literal path. On Windows `?` is not a legal filename character, so the deny can never match, and it is silently a no-op. That is the exact failure WPATH-01 was meant to remove ("a `*` in a deny entry is a silent literal that matches nothing"). The manifest schema (`capability-manifest.schema.json`, `FsDeny.path`) has no pattern constraint either.
**Fix:** Move the metacharacter and D-09 checks into `add_deny_entry_inner`, so every deny source shares one gate. Reject `? [ ] { }` there regardless of whether `*` is present, and apply the same check to manifest grants (D-18).

### WR-02: D-18 is not enforced for `policy.add_allow_*`, but the docs say it is

**File:** `crates/nono-cli/src/profile/mod.rs:1826-1846`; `docs/cli/features/profile-authoring.mdx` (Glob Deny Entries, second bullet)
**Issue:** The doc says a glob character in "`policy.add_allow_*`" is rejected at profile load. `allow_fields` lists only the six `filesystem.*` fields. `policy.add_allow_read`, `add_allow_write` and `add_allow_readwrite` are never checked.
**Fix:** Add the three `policy.add_allow_*` vectors to `allow_fields`, and extend `path_pattern_rejects_allow_side_globs_in_every_allow_field` to cover them.

### WR-03: `paths_start_with` treats `..` as a normal component, so the "single predicate" disagrees with the OS

**File:** `crates/nono/src/path.rs:63-85, 122`; consumers include `crates/nono/src/sandbox/windows.rs` (`windows_paths_start_with_case_insensitive`, used by `validate_command_args`)
**Issue:** `normalize_verbatim` pushes `..` through unchanged, and the comparison is purely lexical.
- `paths_start_with("C:\work\..\Users\X\.ssh\id_rsa", "C:\work")` returns **true**. Win32 resolves `..` lexically, so the OS opens `C:\Users\X\.ssh\id_rsa`. The phase routed `validate_command_args` through this helper, so an absolute argument written with `..` passes the "inside policy" check. This is pre-existing semantics, now centralised.
- A non-existent deny path containing `..` keeps its raw form. `resolve_parent_symlinks` errors on `..` (`file_name()` is `None`) and is only warned about, so overlap comparison against a canonical grant misses.

The doc comment claims the helper "agrees with how the OS treats two spellings of one path".
**Fix:** On Windows, normalise lexically in `normalize_verbatim` (pop on `ParentDir`, never above the prefix/root), mirroring Win32 `GetFullPathNameW`. Alternatively, have callers refuse paths that still contain `..`. Add a test with a `..` spelling.

### WR-04: `normalize_verbatim` is lossy only on the verbatim branch, so mixed spellings of a non-Unicode path compare unequal

**File:** `crates/nono/src/path.rs:104-125`
**Issue:**
- A `\\?\`-prefixed path is rebuilt from `to_string_lossy()`, which turns an unpaired surrogate into U+FFFD.
- A non-verbatim path keeps its raw `OsStr`.

So `\\?\C:\a\<D800>` (a canonical grant) and `C:\a\<D800>\secret` (a raw, non-existent deny) differ at the `<D800>` component, and `grant_overlaps_deny` misses the overlap. Phase 126 explicitly made `normalize_windows_launch_path` lossless for this reason (D-14), but the comparison helper was not.
**Fix:** Strip the prefixes on `encode_wide()` units (as `normalize_windows_launch_path` now does), and compare components with an ASCII-only fold on the raw `u16`s.

### WR-05: The lossy validator view can make an out-of-policy argument look allowed, contrary to its own comment

**File:** `crates/nono-cli/src/exec_strategy_windows/mod.rs:533-545`
**Issue:** The comment claims "a lone surrogate becomes U+FFFD in this view, which cannot make an otherwise-denied absolute path prefix look allowed". That is false when a granted directory's own name contains U+FFFD (a legal NTFS name).

For example, with grant `C:\w\�` (literal U+FFFD), the argument `C:\w\<D800>\x` is shown to the validator as `C:\w\�\x` and passes the check. The real path is outside the grant. This is a defense-in-depth layer, not kernel enforcement, but the residual was accepted on a false premise.
**Fix:** Build the view so a lone surrogate maps to a character that cannot occur in a real path (for example `?` or `*`), or refuse path-like arguments that are not valid Unicode. Correct the comment and the 126-10 residual record.

### WR-06: UNC aliases of local paths bypass the overlap check

**File:** `crates/nono/src/path.rs:47-62` (D-12 handling); `crates/nono-cli/src/deny_model.rs:239-317`
**Issue:** UNC paths are compared on their redirector form with no resolution (D-12). A grant spelled `\\localhost\C$\Users\X`, `\\127.0.0.1\c$\...`, a user-created share pointing into the profile, or a drive mapped to such a share canonicalises to `\\?\UNC\localhost\C$\Users\X`. That never component-matches the deny `C:\Users\X\.ssh`.

The Windows backend has no UNC rejection (`crates/nono/src/sandbox/windows.rs`), so if the ACL or label grant succeeds over SMB, it lands on the real directory while the deny-within-allow refusal stays silent. This is not live-verified. The docs state that the same check runs on every launch path without this caveat.
**Fix:** Refuse UNC grants whose server is loopback (`localhost`, `127.0.0.0/8`, `::1`, the machine's own name), or refuse UNC grants on Windows outright until a resolution is implemented. Document the remaining limit next to D-12.

### WR-07: `GlobDenyRoot::matches_with` fails open

**File:** `crates/nono-cli/src/deny_model.rs:153, 176-181`
**Issue:**
- `let Ok(matcher) = compile_remainder(..) else { return false; }`
- `split_literal_prefix` returning `None`, which also yields false.
- `relative_after` returning `None` on a non-UTF-8 component.

All three make a security predicate answer "does not match" on an internal error. Today the patterns are compiled at creation, so the compile path is not reachable. But `DenySet::from_parts` is public to both binaries and takes arbitrary roots, so a future constructor would silently disable the point-like glob check.
**Fix:** Compile once at construction (store the `GlobMatcher` in `GlobDenyRoot`, built by a fallible constructor), so `matches` cannot hit an error. For a non-UTF-8 candidate under the root, return `true` (fail closed).

### WR-08: Supervisor-brokered file handles on Windows are not checked against the DenySet (scope note, pre-existing)

**File:** `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:2292-2305` (outside the reviewed list; reached from the reviewed `exec_strategy_windows/mod.rs`)
**Issue:** D-03 / `ValidatedCaps` covers launch-time caps only. An approved runtime `HandleKind::File` request opens and brokers any path through `open_windows_supervisor_path` without consulting the deny set (there is no `deny_paths` / `DenySet` reference in the supervisor). The interactive approval is the only gate, so a path under a policy-group deny (for example `~/.ssh/id_rsa`) is one "approve" away, and the prompt does not say it is denied. This is not a regression, but the docs' "same check runs on every launch path" may be read as covering it.
**Fix:** Pass the `DenySet` into the supervisor. Auto-deny, or at least flag in the prompt, requests where `grant_overlaps_deny(path, true, deny)` holds. Otherwise, record this explicitly as out of scope in the parity contract.

## Info

### IN-01: User-facing error strings were mangled (lost `\` continuations)

**File:** `crates/nono-cli/src/deny_model.rs:307` (26-space run inside the glob-conflict line), `:333-370` (literal newlines plus 9-space indents in `overlap_message` and `.join`), `crates/nono-cli/src/agent_cli.rs:642` (two 22-space runs)
**Issue:** The `"...\n\` continuations from the pre-phase text were replaced by raw line breaks and indentation, so the D-11-mandated error text renders with stray whitespace.
**Fix:** Restore `\n\` continuations, or use `concat!`.

### IN-02: Duplicate `#[cfg(test)]` on the agent_cli test module

**File:** `crates/nono-cli/src/agent_cli.rs:1087-1089`
**Fix:** Remove the second attribute, and restore the blank line after the section rule.

### IN-03: D-17 classifier is public but unused

**File:** `crates/nono/src/path.rs:209-240`
**Issue:** `classify_reparse_tag`, `ReparseKind` and `is_name_surrogate_tag` are never called by `collect_link_hops`. The walk relies implicitly on std's `is_symlink()` (name-surrogate bit) and on `read_link` failing for other surrogate tags. Two encodings of one rule can drift.
**Fix:** Either use the classifier in the walk (read the tag via `FILE_ATTRIBUTE_TAG_INFO`), or delete it and document the std-based equivalence with a test.

### IN-04: The environment block's sort order is not the Windows order (pre-existing, moved code)

**File:** `crates/nono-cli/src/child_env.rs:87-99`
**Issue:**
- The block is sorted by ASCII *lowercase*. Windows sorts case-insensitively by *uppercase*, so `_ [ \ ] ^` and backtick order differently (for example `A_B` vs `AB`).
- An empty `env_pairs` produces a single NUL, not a double NUL.

Both are harmless today, but the doc comment says "as Windows requires".
**Fix:** Fold with `to_ascii_uppercase`, and emit `[0, 0]` for an empty set.

### IN-05: `matches_with` ignores its `windows` parameter for the original-prefix separator

**File:** `crates/nono-cli/src/deny_model.rs:182-186`
**Fix:** Use `if windows { ... }` instead of `cfg!(target_os = "windows")`, so the function is testable cross-platform as its doc claims.

### IN-06: Doc lists `\\??\` but the code rejects `\??\`

**File:** `docs/cli/features/profile-authoring.mdx:332`
**Fix:** Write `\??\` (a `\\??\...` form is rejected anyway, as ADS, via the `:`).

### IN-07: `#[allow(dead_code)]` on the nono-agentd include sites

**File:** `crates/nono-cli/src/bin/nono-agentd.rs` (the `deny_model` / `validated_caps` includes)
**Issue:** The allow is justified in a comment, but CLAUDE.md discourages it, and it would also hide a genuinely dead mint helper in the daemon.
**Fix:** Consider narrowing to item-level `#[cfg_attr(..., allow(dead_code))]` on the unused accessors, or split the shared files so the daemon includes only what it uses.

---

_Reviewed: 2026-10-21T09:15:58Z_
_Reviewer: Claude (gsd-code-reviewer)_
_Depth: standard_
