---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
reviewed: 2026-10-20T18:00:00Z
depth: standard
scope: re-review of fix commits only (git diff b3813dd7..HEAD -- crates/)
files_reviewed: 9
files_reviewed_list:
  - crates/nono-cli/src/why_runtime.rs
  - crates/nono-cli/src/query_ext.rs
  - crates/nono-cli/src/request_ids.rs
  - crates/nono-cli/src/terminal_prompt.rs
  - crates/nono-cli/src/terminal_approval.rs
  - crates/nono-cli/src/cli.rs
  - crates/nono-cli/src/profile_save_runtime.rs
  - crates/nono-cli/src/diagnostic/formatter.rs
  - crates/nono-cli/src/exec_strategy_windows/supervisor.rs
findings:
  critical: 1
  warning: 5
  info: 8
  total: 14
status: issues_found
---

# Phase 125: Code Review Report (iteration 2, fix re-review)

**Reviewed:** 2026-10-20T18:00:00Z
**Depth:** standard (fix hunks `b3813dd7..HEAD`, plus the callers and callees they depend on: `nono::try_canonicalize`, `query_path`, the formatter's suggestion sites, `PumpToken`/`PromptSession`, the Windows dispatcher loop)
**Files Reviewed:** 9
**Status:** issues_found

## Summary

Five of the eight fixes are correct for the defect they target: CR-01, WR-01, WR-02, WR-04 and WR-05. Two are incomplete: CR-02 and WR-03. Three fixes introduced new defects: CR-01, WR-03 and WR-06.

The fixes did not create a new path to an approval grant. The pump rewrite keeps the D-14a/D-31 property: every console read happens after a park check, and a line read before a prompt starts is pre-prompt type-ahead. WR-05's reorder is atomic because the dispatcher is one thread that owns a `&mut HashSet`.

The serious remaining problem is in profile-save. The CR-02 fix classifies the *resolved* path but still records the *raw* path, and that raw path can contain symlinks. A grant saved through an agent-writable symlink can be re-pointed by the agent before the next session loads it.

### Per-finding verdicts

| Original | Verdict | Notes |
|---|---|---|
| CR-01 | **CORRECT, plus NEW defects** | `cfg!(target_os = "macos")` is right. On Linux, Landlock has no deny-within-allow. An overlapping deny is a startup hard error. A deny equal to an allowed dir, or under a file grant, is not enforced and now correctly reports ALLOWED with the note. A non-overlapping deny now falls through to `query_path`'s allow-list DENIED. That verdict is truthful, but it now carries a grant suggestion for the deny-listed path (WR-03). The note is spliced into the machine-readable `reason` code (WR-04). |
| CR-02 | **INCOMPLETE** | The `..` handling is sound on Linux. `file_name()` returns `None` on a trailing `..`, so the ancestor walk returns the raw path, any surviving `..` is refused, and nothing escapes. On Windows, `canonicalize` collapses `..` lexically, which matches what the OS does at open time. The UNC skip is **not** fail-closed: it classifies structurally (IN-06). The recorded grant is the **raw** path, not the canonical one (CR-01 below). |
| WR-01 | **CORRECT** | Peek is bounded at 65 536 records (about 1.3 MB). Leading non-input records are drained. An oversized window drops input rather than wedging the queue. That data loss is documented. One minor input loss: leading editing keys are drained (IN-04). |
| WR-02 | **CORRECT** | Capacity-1 `sync_channel`. When it is full, `try_send` hands the bytes back to `pending`, the pump sleeps 20 ms and goes back to the park check. Input is **retained, not dropped**. At most 2 lines plus 4 KiB are buffered. The pump takes no lock that `PromptSession::begin` holds across its cv wait, so it cannot deadlock. Minor: a silent early return (IN-05), and the internal reason text reaches the child (IN-07). |
| WR-03 | **INCOMPLETE, plus NEW defect** | The guard was added at two callers, not at the shared site that D-16 mandates. `nono why`, the Windows surface, is still unguarded for existing targets (WR-02). The new predicate is routed through the "protected nono state" check, so sensitive-root dirs get mislabelled (WR-01). |
| WR-04 | **CORRECT** | `conflicts_with = "self_query"` is right, and no in-repo caller uses `--self` together with a domain flag. The deny-only rejection rejects no valid `nono run` configuration. The profile branch is still more permissive than `nono run` (IN-02). |
| WR-05 | **CORRECT** | Token check, then `check_and_record`, then the kind check and the backend. Only `SupervisorMessage::Request` touches `seen_request_ids`. The dispatcher loop (`supervisor.rs:599-630`) is single-threaded and owns the set mutably, so two duplicate valid requests cannot both pass. No valid-token request reaches a backend before its id is recorded. Windows now intentionally diverges from Unix ordering, and that should be recorded against D-29 in the dispositions. |
| WR-06 | **CORRECT, plus NEW defect** | CONOUT$ is opened per `console()` call and owned by `WindowsConsole`, so it closes on Drop. `available()` drops its probe handle. Output mode is never changed, so there is nothing to restore. The input mode restore is in Drop and runs on unwind. However, writing raw UTF-8 through `WriteFile` regresses non-ASCII rendering (WR-05). |

## Critical Issues

### CR-01: profile-save persists the raw, symlink-bearing target, so the agent can re-point a saved grant (CR-02 incomplete)

**File:** `crates/nono-cli/src/query_ext.rs:1047-1080` (`suggested_flag_parts_with`), `:1109-1115`; `crates/nono-cli/src/profile_save_runtime.rs:631`, `:664-680`
**Issue:**
- `suggested_flag_parts_with` substitutes the resolved form **only when the raw path contains `..`** (`let path = if has_parent_dir(path) { resolved } else { path }`).
- For an existing target it returns `path.to_path_buf()` unchanged.
- `is_over_broad_parent` classifies the canonical parent. The `(flag, target)` that `add_patch_grant` stores in the patch is the raw spelling.

The attack runs as follows:

1. In its writable workspace the child creates `ws/l -> ~/.config/someapp`, which is not a sensitive root.
2. It writes `ws/l/new` and is denied.
3. The guard canonicalizes `ws/l` to `~/.config/someapp` and passes it.
4. Profile-save records `--write ws/l`. The operator approves a path that *looks* workspace-local.
5. While the session is still running, the agent re-points `ws/l -> ~/.local/share` (or any root that contains no protected root).
6. At the next load the grant is canonicalized and becomes write access to `~/.local/share`.

At save time the classification was correct, but it is not bound to what was persisted. The D-16 class rule is not re-applied at load: only the protected-root overlap check runs there. This is the symlink half of the original CR-02 threat ("a symlink the child creates in a writable workspace"). The fix covered the suggestion text but not the persisted grant. The same applies to `ws/l/../b` when `..` resolves through a symlink: the resolved form is used there. And it applies to any existing target, which takes the early-return branch.

**Fix:** Persist the canonical target and classify the same value you store:
```rust
// profile_save_runtime.rs, add_patch_grant
let (flag, target) = query_ext::suggested_flag_parts(path, access);
let target = query_ext::canonical_for_classification(&target); // make pub(crate)
// ...protected / over-broad checks on `target`, then insert `target`
```
Optionally, have `suggested_flag_parts_with` always return the resolved form when it differs from the raw one, not only when `..` is present. Add a unix test: symlinked parent to a non-sensitive dir, assert that the saved key is the canonical path. Add a perturbation row that reverts to the raw path.

## Warnings

### WR-01: WR-03 fix labels home/AppData/root directories as "protected nono state" (new defect)

**File:** `crates/nono-cli/src/diagnostic/formatter.rs:2021-2037` (and consumers at `:1249-1252`, `:1509-1510`, `:1599-1600`, `:1700-1701`, `:1721-1722`, `:1768`, `:1954`)
**Issue:** `suggestion_is_over_broad` was added inside `is_path_suggestion_protected`. Every caller of that function treats `true` as "overlaps protected nono state":
- it prints `PROTECTED_STATE_NOTICE` ("This path overlaps protected nono state and cannot be granted or saved to a profile.");
- it labels list rows "protected nono state";
- it increments `protected_root_blocked`;
- it sets `primary_protected_root_attempt`.

A denial on an existing `~/.config`, `~/.cache`, `/` or `C:\` therefore tells the operator something false. These paths are not nono state, and they *can* be granted manually.

It also pre-empts the D-26 path. Take `--read ~/.config` granted and a write on `~/.config` denied. Before the fix this printed `narrow_broad_grant_message` (from `suggested_upgrade_flag_for_existing_capability`). It now prints the protected-state notice instead.

**Fix:** Keep the two predicates separate. Add `is_path_suggestion_over_broad`, and in each branch print `narrow_broad_grant_message(path)` (or the D-16 narrow-grant text) when it is true. Leave `is_path_suggestion_protected` meaning only the protected-root overlap. Add a formatter test that asserts an existing AppData dir produces the narrow message and not `PROTECTED_STATE_NOTICE`.

### WR-02: WR-03 guard is not at the shared site; `nono why` still suggests `--read C:\Users\u\AppData\Roaming` (incomplete)

**File:** `crates/nono-cli/src/query_ext.rs:1053-1055` (existing-target early return), `:1109-1115`; reached from `query_path` at `:206` and `:224` via `suggested_flag_for_path`
**Issue:** D-16 is "one guard, at the shared site", and the shared site drives `nono why` on Windows. The fix left the existing-target early return in `suggested_flag_parts_with` unguarded. It added `suggestion_is_over_broad` only at the formatter and profile-save callers, and both are Unix-only modules.

On every platform, `nono why --path C:\Users\u\AppData\Roaming --op write` (or `~/.config`, `C:\`, `/`) still returns `suggested_flag: "--write C:\Users\u\AppData\Roaming"`. `suggestion_is_over_broad` is `#[cfg(not(target_os = "windows"))]`, so the Windows `why` path cannot even call it. `suggestion_sites_are_guarded` still passes, because it checks for a token, not for behaviour on this branch.

**Fix:** Apply the class rule inside `suggested_flag_parts_with` for existing directories. Either return the narrow-grant outcome there, or change `query_path`'s `suggested_flag` to `None` (plus a narrow-grant detail) when `suggestion_is_over_broad_with` is true. Drop the Windows cfg on `suggestion_is_over_broad`. Add a `query_path` test on an existing AppData-root fixture that asserts no directory flag is suggested.

### WR-03: CR-01 fix makes `nono why` suggest granting a path the profile explicitly denies (new defect)

**File:** `crates/nono-cli/src/why_runtime.rs:316-341`
**Issue:** Off macOS, when a `filesystem.deny` rule matches a path that no capability grants, `path_verdict` returns `query_path`'s `Denied { reason: "path_not_granted", suggested_flag: Some(...) }`.
- The deny rule is not mentioned: the note is added only to `Allowed`.
- A copy-paste grant flag is attached. For a missing child it can widen to the parent directory.

Before the fix this answered `filesystem_deny` with no flag. A user-profile deny such as `~/proj/.env` (not in the built-in sensitive list that `check_sensitive_path` catches) now yields `Try: --read-file ~/proj/.env`. On Linux, file grants are skipped by `validate_deny_overlaps`, so following that advice silently voids the operator's own deny rule. On Windows, deny rules are never enforced, so the grant goes straight through.

**Fix:** When `matching_deny_path` hits and the verdict is `Denied`, set `suggested_flag = None` and annotate `details` with the same "named by a filesystem.deny rule (not enforced on this platform; granting it would expose it)" text. Add a test for each branch.

### WR-04: CR-01 note is spliced into the machine-readable `reason` code

**File:** `crates/nono-cli/src/why_runtime.rs:330-338`
**Issue:** `reason` is a stable code (`"granted_path"`, `"proxy_allowed"`, `"filesystem_deny"`). The fix appends free text to it: `"granted_path; NOTE: a filesystem.deny rule (...) names this path but is not enforced on this platform"`. `nono why --json` serializes that verbatim. Any consumer that matches `reason == "granted_path"`, such as hooks, scripts or the bindings' docs contract, now misclassifies exactly the case the note exists to flag. The fix report says this was done to avoid touching about 15 constructors.

**Fix:** Add `#[serde(skip_serializing_if = "Option::is_none")] note: Option<String>` to `QueryResult::Allowed`. `..Default`-style helpers or a constructor fn keep the churn small. Print it as its own `Note:` line in `print_result`. Leave `reason` as the bare code.

### WR-05: WR-06 writes UTF-8 bytes to CONOUT$ with `WriteFile`, so non-ASCII prompt text is mis-rendered (new defect)

**File:** `crates/nono-cli/src/terminal_prompt.rs:430-435`, `:521-527`
**Issue:** `std::fs::File::write_all` on a console handle is `WriteFile`. Conhost decodes those bytes with the console output code page, usually OEM 437 or 850, or 1252, not UTF-8. The previous `std::io::stderr()` detected a console and transcoded through `WriteConsoleW`.

The approval prompt embeds child-controlled paths and names, which are sanitized only for control characters (`terminal_approval.rs:106-145`). A request for `C:\Users\Ñame\...`, or the CWD-share prompt for a non-ASCII directory, now shows mojibake in the consent text the operator is approving. Under a Latin-1 output code page, a UTF-8 continuation byte of `0x9B` decodes to C1 CSI after `sanitize_for_terminal` has already run. That is an edge case, but the consent text is the security surface.

**Fix:** Write through `WriteConsoleW` on the CONOUT$ handle (encode with `s.encode_utf16()` and loop until every unit is written). Fall back to deny if it fails. Add a unit test for the encoding helper with a non-ASCII string.

## Info

### IN-01: Unresolvable-`..` branch still puts `..` into the suggestion and the saved grant

**File:** `crates/nono-cli/src/query_ext.rs:1064-1066`
**Issue:** `return (grant_flag(requested, true), path.to_path_buf())` returns the raw path, `..` included. The comment two lines above says "the suggestion cannot carry `..` into a grant". The grant is exact-file, so it never widens, but profile-save stores `.../nope/../x`. `guard_refuses_unresolvable_parent_dir` checks only the flag.
**Fix:** Return `resolved`, or skip the suggestion and refuse the save for an unresolvable path. Make the comment match the code.

### IN-02: WR-04 profile-branch check is looser than `nono run`

**File:** `crates/nono-cli/src/why_runtime.rs:183-188` vs `crates/nono-cli/src/sandbox_prepare.rs:310-332`
**Issue:** `why` counts network-profile hosts as "allow" entries. `validate_deny_domain_requires_allow_domain` counts only `allow_domain` and `--allow-domain`. A profile with `network_profile` plus `deny_domain` and no `allow_domain` is refused by `nono run`, but `why` still answers for it. This is the WR-04 residual. It is not a false grant.
**Fix:** Pass the profile's explicit `allow_domain` plus the CLI `--allow-domain` list to `check_domain_context`, matching `run`.

### IN-03: `check_domain_context` error text contains runs of embedded spaces

**File:** `crates/nono-cli/src/why_runtime.rs:367`
**Issue:** The `\` line continuations were lost, so the message reads `allow_domain /              --allow-domain`.
**Fix:** Restore the `\` continuations, as in `sandbox_prepare.rs:319-326`.

### IN-04: The pump drains leading editing keys, so history recall and Alt+Numpad input are lost

**File:** `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:2507-2530`
**Issue:**
- `KeyOther` covers key-down records with `UnicodeChar == 0`: Up arrow, F7, F3, Home, Del. It also covers key-up records, including the Alt key-up that carries the Alt+Numpad composed character.
- When these are at the head of the queue, `Drain(leading)` consumes them. Cooked-mode history recall (Up arrow as the first key of a line) and Alt+Numpad characters therefore never reach conhost's line editor.

Nothing is granted by this. The defect is silent input loss.
**Fix:** Drain only `QueueEvent::Other` and key-up records with no character, or document the limitation in HUMAN-UAT row 10.

### IN-05: The pump exits silently when `try_clone` fails

**File:** `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:2607-2609`
**Issue:** `let Ok(writer_file) = child_stdin.try_clone() else { return; };` loses child stdin for the whole session with no log. This fails closed: the token drop unregisters the pump, so prompts still work. But it cannot be diagnosed.
**Fix:** Log a `tracing::warn!` with the error before returning.

### IN-06: The UNC skip classifies structurally rather than refusing

**File:** `crates/nono-cli/src/query_ext.rs:868-881`, `:836-848`
**Issue:**
- A UNC path is never resolved, so a junction or symlink on the share is not followed. With folder-redirected AppData (`\\fs\users\u\AppData`), such a link can hide the root.
- `\\server\share\.` counts 3 segments and is not treated as a share root.

Today neither case is reachable from agent input: the Windows caller (`query_path`) has already canonicalized, and the formatter and profile-save are Unix-only. The orchestrator's question "UNC skip fail-closed?" is therefore answered: no, it is classified structurally.
**Fix:** If the guard ever gets an agent-fed Windows caller, refuse widening for any UNC path (return `true` from `is_over_broad_parent`), and ignore `.` segments in the segment count.

### IN-07: The consent-guard error text is now returned to the sandboxed child

**File:** `crates/nono-cli/src/terminal_approval.rs:31-33`, `:57-60`
**Issue:** The `Denied { reason }` goes back over the capability pipe. The child now learns supervisor-internal state, such as "console input pump did not park" or CONIN$/CONOUT$ open errors. That is low sensitivity, but it is more than the operator-facing need.
**Fix:** Keep the detailed reason in the audit entry and the warn log. Send the child a generic reason.

### IN-08: The new environment-dependent tests skip silently

**File:** `crates/nono-cli/src/diagnostic/formatter.rs:3238-3241`; `crates/nono-cli/src/profile_save_runtime.rs:859-861`
**Issue:** `test_footer_never_suggests_allow_cwd_for_sensitive_cwd` and `existing_sensitive_directory_is_refused` both `return` (pass) when `home_dir` or `config_dir` is absent or not a directory. That can happen in the cross container, so they can pass with no assertion executed. Neither test asserts that `PROTECTED_STATE_NOTICE` is absent, so WR-01 above went unnoticed.
**Fix:** Use a tempdir with injected roots (the `_with` variants), or assert that the precondition holds instead of returning.

---

_Reviewed: 2026-10-20T18:00:00Z_
_Reviewer: Claude (gsd-code-reviewer)_
_Depth: standard_
