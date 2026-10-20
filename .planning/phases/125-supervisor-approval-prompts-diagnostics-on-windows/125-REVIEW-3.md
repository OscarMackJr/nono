---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
reviewed: 2026-10-20T22:00:00Z
depth: standard
scope: re-review of round-2 fix commits only (git diff a52ffa49..HEAD -- crates/)
files_reviewed: 7
files_reviewed_list:
  - crates/nono-cli/src/query_ext.rs
  - crates/nono-cli/src/diagnostic/formatter.rs
  - crates/nono-cli/src/profile_save_runtime.rs
  - crates/nono-cli/src/learn.rs
  - crates/nono-cli/src/learn_windows.rs
  - crates/nono-cli/src/why_runtime.rs
  - crates/nono-cli/src/terminal_prompt.rs
findings:
  critical: 1
  warning: 5
  info: 2
  total: 8
status: issues_found
---

# Phase 125: Code Review Report (iteration 3, round-2 fix re-review)

**Reviewed:** 2026-10-20T22:00:00Z
**Depth:** standard. Covers the fix hunks `a52ffa49..HEAD`, plus the callers and callees they depend on: `nono::try_canonicalize`, `learn::{learned_target_for_access, minimize_learned_entries, push_fs_summary_section}`, `why_runtime::matching_deny_path`, core `diagnostic/codes.rs`, and the `init_tracing` default filter.
**Files Reviewed:** 7
**Status:** issues_found

## Summary

Routing everything through one choke point is a real improvement. `query_path`, the formatter sites, and profile-save now classify and emit the same canonical value. Persisting the symlink spelling, the round-2 CR-01 defect, is closed for any symlink that exists at save time. No reviewed site emits a grant flag for a sensitive root that was refused.

The remaining problems:

1. **`nono learn` loses grants the run needed (new defect, Critical).** The choke point runs *after* `minimize_learned_entries`. A refused directory such as `~` takes all of its already-collapsed children with it.
2. **The class test checks tokens, not behaviour.** It passes while `learn_windows.rs` routes only 1 of 6 result sets through the choke point. It cannot see the learn summary formatter at all.
3. **WR-03 is only half fixed.** A suggested directory grant that *contains* an unenforced deny rule is still offered.
4. **R4 wording is still untruthful in three places.** These are the `Unresolvable` refusal, the D-26 fallback, and `SensitiveRoot.describe()`.

### Per-finding verdicts (REVIEW-2)

| Original | Verdict | Notes |
|---|---|---|
| CR-01 (raw symlink grant saved) | **CORRECT, with a residual** | `add_patch_grant` keys the map by `decision.target()`, which `canonical_for_classification` produced (`profile_save_runtime.rs:632-633`, `:668-683`). An existing symlink and a symlinked parent both resolve. Residual: a *dangling* symlink at the leaf is not resolved and can still be persisted by its link spelling (WR-04 below). |
| WR-01 (sensitive roots mislabelled protected) | **INCOMPLETE** | `is_path_suggestion_protected` now matches only `ProtectedState` (`formatter.rs:2061-2066`), which is correct. The other reasons still get the wrong text: `Unresolvable` is counted and worded as "is or covers a home, system or application-data root", the D-26 fallback prints "narrow" for every refusal reason, and `SensitiveRoot.describe()` tells users to "narrow the existing broad grant" when no grant exists (WR-03). |
| WR-02 (`nono why` existing sensitive root) | **CORRECT** | `query_path` calls `decide_grant` on all platforms (`query_ext.rs:192`), and both Denied arms use `decision.flag_string()`. The new test reads the real HOME without the env lock, so it is flaky (WR-05). |
| WR-03 (unenforced deny voided by suggestion) | **INCOMPLETE** | The flag is suppressed only when the *queried path* sits under a deny rule. A suggestion that widens to a parent, or names an existing directory, that *contains* a deny rule is still emitted (WR-02). |
| WR-04 (`note` spliced into `reason`) | **CORRECT** | `note: Option<String>` carries `#[serde(default, skip_serializing_if = "Option::is_none")]` (`query_ext.rs:58-61`), so old JSON still deserializes and the field is absent when unset. No in-repo consumer is affected: `exec_strategy.rs:2413` matches only `reason` on Denied, and the C bindings use the core `nono::query::QueryResult`, not this type. No schema file references the shape. `print_result` prints a separate `Note:` line. |
| WR-05 (UTF-8 to CONOUT$) | **CORRECT** | `ConsoleOutput` owns the CONOUT$ `File` and drops with `WindowsConsole`. `write_all_utf16` loops on partial writes, rejects `n == 0` and `n > rest.len()`, and fails the prompt on error. The chunk is capped at 8192 units and trimmed so it never ends on a high surrogate. `lpNumberOfCharsWritten` is in u16 units, which matches the slice arithmetic. The surrogate trim is untested (IN-02). |
| IN-01 (`..` saved raw) | **CORRECT** | When a `..` survives, both entry points return `Refused(Unresolvable)` (`query_ext.rs:872-877`, `:1236-1241`), and `add_patch_grant` returns before any write. |
| IN-08 (vacuous skips) | **CORRECT** for the two named tests | Both now inject HOME (and XDG_CONFIG_HOME) under `lock_env` and assert the precondition. A *new* environment-dependent test was added without the lock (WR-05). |

### Focus-question answers

- **Site enumeration.** I found these production grant-text and grant-persist sites: `query_ext::GrantDecision::flag_string`, the unix-socket echo, `allow_domain_suggestion`, the formatter's keychain lines, `sandbox_prepare` and `launch_runtime` operator echoes, core `sandbox/windows.rs`, **`learn.rs::push_fs_summary_section` (`learn.rs:338-342`)**, **learn `to_profile_patch` / `to_json`**, `profile_save_runtime::build_run_profile_patch`, and **core `nono/src/diagnostic/codes.rs:109-118` (legacy `IpcDenialRecord::suggested_flag`)**. All but the three in bold are covered by the allowlist. For those three, see WR-01.
- **R1.** Every site I traced emits the decision's canonical target. No site re-derives the path from raw input after the decision. `shorten_path_for_profile` and learn's `shortened_paths` turn the canonical value into `~/…` form, which is display-only. The exception is the dangling-symlink leaf (WR-04).
- **Fail-closed with unresolved roots.** No flag is ever emitted, which is safe. The messages are not honest: the formatter footer reports such paths as covering a home or application-data root, and learn reports "No additional paths needed." (CR-01, WR-03). `unresolved` is set only when all three home sources fail or `ProtectedRoots::from_defaults()` fails. `nono run` itself fails in the second case, so this is rare in practice.
- **Learn drops.** Yes, learn can silently produce a profile that is missing needed grants. See CR-01.

## Critical Issues

### CR-01: `nono learn` drops grants the run needed. A refused ancestor removes its already-minimized children, and a write under home is widened to `~` before the choke point can fall back to the exact file

**File:** `crates/nono-cli/src/learn.rs:1571-1585`, `:1617-1628`, `:1661-1684`, `:239-243`; `crates/nono-cli/src/query_ext.rs:833-853`
**Issue:** `process_accesses` does three steps in this order:
1. It widens a write to a missing file to its parent directory (`learned_target_for_access`, `:1623-1626`).
2. It removes every entry covered by a learned directory of sufficient access (`minimize_learned_entries`).
3. Only then does it call `grantable_targets`, which drops refused directories.

When the dropped directory is a sensitive root, every child that step 2 already folded into it disappears too.

The trigger is very common. A shell or REPL writes a missing `~/.python_history` or `~/.bash_history`, which step 1 turns into a Write grant on `~`. Any opendir/stat on `$HOME` yields a Read entry for `~`, and the two merge to ReadWrite on `~`. Step 2 then deletes `~/proj/...`, `~/.gitconfig`, `~/.config/app/settings.json`, and every other descendant. Step 3 refuses `~`. The learned profile now contains **no** home-subtree grants.

The only signal is one `tracing::warn!` about `~`. That line is invisible with `--log-file` or `--silent`, and it does not mention the descendants that were lost. If nothing else was learned and there was no network activity, `to_summary` prints "No additional paths needed." (`:239-243`). The same message appears for *every* learn run whenever `production_sensitive_roots` reports `unresolved`, because `grantable_targets` then refuses every entry.

This also violates D-16 directly: a missing child of a sensitive root must become the exact path with the `-file` flag, never the parent. Learn widens before the choke point, and `decide_existing_grant` has no fallback, so it never offers the exact file either.

**Fix:** Apply the choke point before minimization, and let it make the widening decision:
```rust
// learned_target_for_access: for a missing write target, do NOT widen here;
// record the exact path and let decide_grant choose parent-vs-file:
Err(_) if is_write => (path.to_path_buf(), true),  // widen via decide_grant below
// process_accesses: classify each observed entry first ...
let decision = crate::query_ext::decide_grant(&path, access); // widens only when acceptable
// ... insert decision.target() into learned_entries, THEN minimize_learned_entries.
```
Also:
- Make `grantable_targets` return the refusals alongside the grants.
- Have `to_summary` print a "NOT GRANTED (too broad / protected / unresolvable)" section listing each refused path with `reason.describe()`.
- Do not print "No additional paths needed." when any entry was refused.

Add a test with observed accesses `[~ (read), ~/.hist (write, missing), ~/proj/a.txt (read)]`. Assert that `~/proj/a.txt` survives as a grant, `~/.hist` becomes `--write-file`, and the summary names `~` as refused.

## Warnings

### WR-01: The class test `grant_sites_route_through_choke_point` has concrete blind spots, and one live site already slips through it

**File:** `crates/nono-cli/src/query_ext.rs:2802-2832` (`formats_grant_flag`), `:2834-2846` (`scan_source_files`), `:2949-2973` (`CHOKE_POINT_USERS`), `:2986-2994`; `crates/nono-cli/src/learn_windows.rs:697-719`; `crates/nono-cli/src/learn.rs:246-268`, `:338-342`; `crates/nono/src/diagnostic/codes.rs:109-118`
**Issue:** The test has four blind spots:

1. **It checks for a token, not that each site uses the choke point.** `CHOKE_POINT_USERS` only requires the token to appear *somewhere* in the file. `learn_windows.rs` passes `readwrite_paths` through `grantable_targets` but copies `read_paths`, `read_files`, `write_paths`, `write_files` and `readwrite_files` straight from `guard.result` (`:714-719`). The test is green, and the fix report's site #9 claims full routing. This is latent today, because `classify_and_record_file_access` (`:298`) only fills `readwrite_paths`. Any refinement of the ETW classifier, which `:250-253` invites, silently bypasses D-16.
2. **The flag-shape heuristic misses the learn summary.** `formats_grant_flag` recognises only `{flag} {`, `{flag}{` and `--x {`/`--x https://{`. `push_fs_summary_section` formats `format!("  {} {}", dir_flag, path.display())`, and the flag literals are passed as separate arguments on their own lines. Neither shape matches, so the test cannot see this live site at all. It also misses `--read={}`, `--read "{}"`, `format!("{}{}", "--read ", p)`, and any variable not literally named `flag`, for example `{dir_flag} {}`.
3. **Some files are never scanned.** The scan covers only `nono-cli/src/**` plus `nono/src/sandbox/windows.rs`. Core `nono/src/diagnostic/codes.rs:116-117` formats `"{flag} {}"` from the raw `GrantPath.path` into the serialized `IpcDenialRecord::suggested_flag`. It is unreachable for paths today, because `IpcDenialRecord::new` is only fed socket remediations from `supervisor_linux.rs:1283`. But it is exactly the shape the test exists to catch, and the scan never reads it. `bindings/c/src`, `nono-proxy`, `nono-shell-broker` and `data/hooks/*.sh` are also outside the scan.
4. **Profile JSON emission is invisible.** Learn's `to_profile_patch` and `to_json` write grant arrays with no flag text. The only guard is the token check in point 1.

**Fix:**
- Replace the per-file token check with a per-sink check. Make `LearnResult`'s six sets private and fill them only through `fn insert_grant(&mut self, d: GrantDecision)`. Assert in the test that the only writers of `read_paths|read_files|write_paths|write_files|readwrite_paths|readwrite_files` outside `#[cfg(test)]` are that method and `std::mem::take`.
- Route all six Windows sets through `grantable_targets`.
- Add `learn.rs`'s `push_fs_summary_section` call block to the allowlist, with a guard token that names the choke-point-only insertion API.
- Extend `scan_source_files` to `../nono/src/**`. Add `codes.rs` as an allowlisted exact-echo site, or delete the legacy path flag.
- Broaden `formats_grant_flag`: flag any line that contains a grant-flag literal followed by `"` or `,` within a `format!`/`push` argument list, then allowlist.
- Add perturbation P5: route only one Windows set and expect RED. Add P6: add a raw `result.read_paths.insert(p)` in `learn.rs` and expect RED.

### WR-02: The WR-03 fix suppresses the flag only when the queried path is under a deny rule. A suggested parent or directory that *contains* a deny rule is still offered (incomplete)

**File:** `crates/nono-cli/src/why_runtime.rs:331-357`; `matching_deny_path` at `:295-304`
**Issue:** `matching_deny_path(path, deny_paths)` checks `resolved.starts_with(deny)`, which only asks whether the *query* is inside a deny rule. The suggestion, however, can be a directory: either `query_path` widened a missing target to its parent, or the query itself names an existing directory. Two examples, with deny rule `~/proj/.env`:
- `nono why --path ~/proj/new.txt --op read` returns `Suggested fix: --read ~/proj`.
- `nono why --path ~/proj --op read` returns the same.

On Windows, where deny is not enforced, pasting that flag exposes `~/proj/.env`. This is the exact outcome WR-03 was meant to prevent. On Linux the same paste produces an overlapping-deny startup error, which is fail-closed but still bad advice.

**Fix:** Test the *decision target* against the deny rules in both directions:
```rust
let target = /* parse from suggested_flag, or better: expose the GrantDecision target in QueryResult::Denied */;
let overlaps = deny_paths.iter().any(|d| {
    let d = nono::try_canonicalize(d);
    target.starts_with(&d) || d.starts_with(&target)
});
if overlaps { *suggested_flag = None; /* annotate details */ }
```
Add a test where the deny rule is the child of a missing target's parent, and assert `suggested_flag == None`.

### WR-03: R4 is still untruthful for `Unresolvable` and for the D-26 fallback, and `SensitiveRoot.describe()` cites an "existing broad grant" that does not exist

**File:** `crates/nono-cli/src/diagnostic/formatter.rs:2078-2089` (`is_diagnostic_too_broad`), `:1749-1750`, `:1796-1806`, `:2163-2167`; `crates/nono-cli/src/query_ext.rs:754-756`
**Issue:**
- `is_diagnostic_too_broad` counts `Unresolvable` together with `SensitiveRoot`. The list then labels that row "too broad to grant", and the footer says "This path is or covers a home, system or application-data root; narrow the existing broad grant…". A `..` path, or any path at all when the roots are unresolved, is not a home or application-data root.
- `suggested_upgrade_flag_for_existing_capability` maps *every* refusal to `narrow_broad_grant_message`, through `.unwrap_or_else(|| narrow_broad_grant_message(&target))`. With unresolved roots, an ordinary `--read ~/projects` grant is reported as "narrow the existing broad grant (~/projects)", which is false.
- `RefusalReason::SensitiveRoot.describe()` says "narrow the existing broad grant to the specific directory this command needs". It is shown by `nono why`, through `query_path` → `refusal_note` (asserted in `query_path_on_existing_sensitive_root_suggests_no_flag`, where *no* capability exists). It is shown by profile-save (`note_protected_refusal`). It is shown by `refusal_guidance_line` for observed denials that have no covering capability. In all three cases there is no existing grant to narrow. D-26 scopes the narrow message to the "upgrade the existing grant" site only.

**Fix:** Give `Unresolvable` its own counter and footer sentence. In `suggested_upgrade_flag_for_existing_capability`, match on `decision.refusal()`: use `narrow_broad_grant_message` only for `SensitiveRoot`, `PROTECTED_STATE_NOTICE` text for `ProtectedState`, and `describe()` for `Unresolvable`. Reword `SensitiveRoot.describe()` to something like "it would cover a home, system or application-data root; grant the specific file or subdirectory instead". Keep the "narrow the existing broad grant" wording for the D-26 site. Add a test with `unresolved = true` that asserts no "home, system or application-data" text appears.

### WR-04: A dangling-symlink leaf is not resolved, so profile-save can still persist a re-pointable link spelling (R1 residual)

**File:** `crates/nono-cli/src/query_ext.rs:1234-1256`; `nono::try_canonicalize` at `crates/nono/src/path.rs:15-50`
**Issue:**
- `canonicalize()` fails on a dangling link. The ancestor walk then resolves the parent and re-joins the link's *name*, so `canonical` is the symlink path itself.
- `canonical.exists()` follows the link and returns false, so the target is treated as missing.
- When the parent is refused (home, an AppData or XDG root), the fallback `check_target(canonical, true, …)` emits `--write-file <dir>/<link>`, and `add_patch_grant` persists it.

The agent can later re-point that link at any existing file, for example outside the original grants. At the next load the grant is canonicalized through the new link. This is the round-2 CR-01 attack with a dangling leaf instead of a live one.

The precondition is narrow: the agent must be able to create entries in a sensitive-root directory. That is not impossible, for instance in a session with `--allow ~`.

**Fix:** In `decide_grant_with` and `decide_existing_grant_with`, check `std::fs::symlink_metadata(&canonical)`. If the leaf is a symlink that `canonicalize` could not resolve, return `Refused(Unresolvable)`. Add a unix test: a dangling link directly in the injected home, assert no grant.

### WR-05: `query_path_on_existing_sensitive_root_suggests_no_flag` reads the process HOME without `lock_env`, so it races the HOME-mutating tests added in this round

**File:** `crates/nono-cli/src/query_ext.rs:2237-2261`
**Issue:** The test calls `dirs::home_dir()` and later `query_path` → `production_sensitive_roots()` → `dirs::home_dir()` / `validated_home()`, without taking `crate::test_env::lock_env()`. Several tests in the same binary set HOME to a tempdir under that lock, including `test_footer_never_suggests_allow_cwd_for_sensitive_cwd`, `sensitive_root_denial_uses_narrow_message_not_protected_notice`, and the profile-save tests.

Under a parallel run, HOME can switch, or the temp home can be deleted, between the two reads. The result is either a `home.is_dir()` precondition panic, or a run where the roots differ from the queried `home` and `--write <home>` is suggested. CLAUDE.md requires env-dependent tests to serialise.

**Fix:** Take `let _env_lock = crate::test_env::lock_env();` for the whole test. Better, inject a temp HOME (with `EnvVarGuard`) as the other two tests do.

## Info

### IN-01: The exit-127 binary hint vanishes without explanation when both decisions are refused, and its header names the directory even when the file is suggested

**File:** `crates/nono-cli/src/diagnostic/formatter.rs:1006-1036`
**Issue:** If `decide_existing_grant(parent)` and `decide_existing_grant(binary)` are both refused (unresolved roots, or a binary inside protected state), no Fix line is printed and no refusal is shown. When the file fallback is used, the header still says "grant read access to the binary's directory".
**Fix:** Print `refusal_guidance_line(&decision)` on refusal, and choose the header from `is_file`.

### IN-02: The surrogate-pair trim in `ConsoleOutput::write_units` is not exercised by any test

**File:** `crates/nono-cli/src/terminal_prompt.rs:433-457`, tests `:648-690`
**Issue:** The `Recorder` sink splits surrogate pairs freely (max 1/2/3/5), and `String::from_utf16` reassembles them, so the tests prove only that `write_all_utf16` loops. Nothing proves that `ConsoleOutput` never ends a `WriteConsoleW` call on a high surrogate.
**Fix:** Pull the trim into `fn console_chunk_len(units: &[u16]) -> usize`, and unit-test it with a supplementary-plane character at index 8191.

---

_Reviewed: 2026-10-20T22:00:00Z_
_Reviewer: Claude (gsd-code-reviewer)_
_Depth: standard_
