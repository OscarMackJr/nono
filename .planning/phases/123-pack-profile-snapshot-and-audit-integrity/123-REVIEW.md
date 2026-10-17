---
phase: 123-pack-profile-snapshot-and-audit-integrity
reviewed: 2026-10-17T00:00:00Z
depth: standard
files_reviewed: 42
files_reviewed_list:
  - crates/nono-cli/data/nono-profile.schema.json
  - crates/nono-cli/src/audit_commands.rs
  - crates/nono-cli/src/audit_session.rs
  - crates/nono-cli/src/cli.rs
  - crates/nono-cli/src/command_runtime.rs
  - crates/nono-cli/src/config/user.rs
  - crates/nono-cli/src/exec_strategy.rs
  - crates/nono-cli/src/exec_strategy/env_sanitization.rs
  - crates/nono-cli/src/exec_strategy_windows/launch.rs
  - crates/nono-cli/src/exec_strategy_windows/mod.rs
  - crates/nono-cli/src/exec_strategy_windows/supervisor.rs
  - crates/nono-cli/src/hook_runtime.rs
  - crates/nono-cli/src/hook_runtime_windows.rs
  - crates/nono-cli/src/launch_runtime.rs
  - crates/nono-cli/src/main.rs
  - crates/nono-cli/src/output.rs
  - crates/nono-cli/src/pack_update_hint.rs
  - crates/nono-cli/src/package.rs
  - crates/nono-cli/src/package_cmd.rs
  - crates/nono-cli/src/policy.rs
  - crates/nono-cli/src/profile/mod.rs
  - crates/nono-cli/src/profile_cmd.rs
  - crates/nono-cli/src/profile_runtime.rs
  - crates/nono-cli/src/rollback_commands.rs
  - crates/nono-cli/src/rollback_preflight.rs
  - crates/nono-cli/src/rollback_runtime.rs
  - crates/nono-cli/src/rollback_session.rs
  - crates/nono-cli/src/rollback_ui.rs
  - crates/nono-cli/src/state_paths.rs
  - crates/nono-cli/src/supervised_runtime.rs
  - crates/nono-cli/src/test_links.rs
  - crates/nono/src/audit.rs
  - crates/nono/src/env_glob.rs
  - crates/nono/src/lib.rs
  - crates/nono/src/net_filter.rs
  - crates/nono/src/scrub.rs
  - crates/nono/src/undo/link.rs
  - crates/nono/src/undo/mod.rs
  - crates/nono/src/undo/object_store.rs
  - crates/nono/src/undo/snapshot.rs
  - crates/nono/src/undo/types.rs
  - docs/cli/features/audit.mdx
findings:
  critical: 1
  warning: 7
  info: 6
  total: 14
status: issues_found
---

# Phase 123: Code Review Report

**Reviewed:** 2026-10-17
**Depth:** standard (diff-scoped: `git diff 44058685..HEAD`, with the surrounding code read where needed)
**Files Reviewed:** 42
**Status:** issues_found

## Summary

I reviewed the phase-123 diff with priority on fail-open defects in the areas the brief named.

**Areas that hold up:**

- **Pack containment.** `contained_install_dir` checks the path structure and then compares canonical paths with `Path::starts_with`. The update and outdated lockfile keys and the staging directory are now parsed through the strict grammar.
- **Audit-before-act.** In production, the `strict_append` closure propagates the `Result` from `AuditRecorder::append_event`, so a failed write flips the request to Denied before any broker call.
- **Exit code 74.** The precedence rule is implemented correctly on both platforms.
- **`plan_size_pruning`.** It uses saturating arithmetic throughout and cannot over-prune.
- **Env globs.** Malformed patterns are fatal at every load site (clap, profile prepare, user config, profile redaction). Windows case folding is applied at every call site.
- **`unwrap`/`expect`.** None were added outside test code.

**One BLOCKER.** The new "unlink session-created links" step in `restore_to` runs *after* file restoration, using a link list that was captured *before* restoration. A regular file that the agent replaced with a link is therefore restored and then deleted. Rollback silently loses that file.

**Seven warnings:**

- On Windows, the relaxed removal grammar lets `nono remove acme/foo.` delete the different pack `acme/foo`.
- The new finalize wrapper labels every rollback or snapshot failure as "audit finalization failed".
- The supervisor keeps running after a strict-append failure, so a partially written ledger line corrupts every later record.
- `$WORKDIR` hook scripts can sit in a directory the agent can write, and they run unsandboxed.
- The audit summary dedupes on a `request_id` that the child chooses.
- The `extends` name grammar admits traversal on Windows, with the whole pack store as an allowed root.
- The rewritten walker still silently drops entries it cannot read, which feeds restore's "delete files not in the manifest" step.

**Known items checked:**

- **INTEG-04 row 11b (known).** I traced the production `strict_append` closure in `exec_strategy_windows/supervisor.rs:1970-1984` to `AuditRecorder::record_capability_decision_with_reject_stage`, then to `append_event` (`crates/nono/src/audit.rs:617-645`). That path returns `Err` on serialization and on `write_all`/`flush` failure, and the closure maps the error to `Err(String)`. In production the error is **not swallowed**. Row 11b is a test-coverage gap only, not an exploitable fail-open.
- **Windows `redaction_policy` (known).** `exec_strategy_windows/mod.rs:1221-1236` still uses `ScrubPolicy::secure_default()`. Confirmed unchanged, not re-reported.
- **Also not re-reported:** union semantics for `--max-total-size`, case-sensitive matching of env credential destinations, and the dead code in `boundary_pointer_banner.rs`.

## Narrative Findings (AI reviewer)

## Critical Issues

### CR-01: Rollback deletes a file that the session replaced with a link (data loss)

**File:** `crates/nono/src/undo/snapshot.rs:361-389` (with `:272-345`)
**Issue:** `restore_to` takes `current_links` from `walk_current()` *before* any restore work. The file-restore loop then runs first.

1. **Setup.** Path `P` is a regular file in `manifest.files`. During the session the agent replaced `P` with a symlink or junction (or, on Windows, OneDrive turned it into a cloud placeholder, which is also a reparse point).
2. **Walk.** `P` is absent from `current_files`, because links are not files. It is present in `current_links`.
3. **File restore.** `needs_restore` is true, so `retrieve_to` writes the baseline content to a temp file and renames it over `P`. `P` is now the correct regular file.
4. **Link step.** `P` is not in `manifest.links` (the `known` set) and is not a tracked root. `validate_restore_target(P)` passes, because it only inspects `P`'s *parents* (`:669-760`). `fs::remove_file(&link.path)` then **deletes the file that was just restored**.

**Result:** `P` is gone after a "successful" rollback, and `applied_changes` reports it as restored. A sandboxed agent can do this deliberately: replace any tracked file with a link and the user's rollback destroys the file. A Windows cloud-file dehydration during a long session can trigger it with no malicious intent.

No test covers the file-replaced-by-link case. The existing tests cover a newly created link, a removed link, and a tracked root that became a link.

**Fix:** Skip the unlink for any path that `manifest.files` restores. Better still, unlink session-created links *before* the file-restore loop, so the restore writes into a freed path:

```rust
// Before the "Restore files from manifest" loop:
let known: HashSet<&Path> = manifest.links.iter().map(|l| l.path.as_path()).collect();
for link in &current_links {
    if known.contains(link.path.as_path())
        || self.tracked_paths.iter().any(|t| t == &link.path)
    {
        continue;
    }
    if let Err(e) = self.validate_restore_target(&link.path) {
        restore_failures.push((link.path.clone(), e.to_string()));
        continue;
    }
    // Re-check, immediately before removal, that the entry is STILL a link.
    match fs::symlink_metadata(&link.path) {
        Ok(m) if is_link_or_reparse(&m) => {
            let r = fs::remove_file(&link.path).or_else(|_| fs::remove_dir(&link.path));
            if let Err(e) = r { restore_failures.push((link.path.clone(), format!("Failed to unlink: {e}"))); }
        }
        _ => {}
    }
}
// ...then restore manifest.files (P is now free and gets recreated).
```

Add a regression test: baseline file `f`, replace `f` with a link, `restore_to(&baseline)`, then assert that `f` is a regular file with the baseline content.

## Warnings

### WR-01: On Windows, the removal grammar lets `nono remove ns/name.` (or `name `) delete a different pack

**File:** `crates/nono-cli/src/package.rs:326-352` (`validate_component_structure`), `crates/nono-cli/src/package_cmd.rs:67-133`
**Issue:**

1. **Fallback.** `run_remove` falls back to `parse_package_ref_for_removal` and `package_install_dir_for_removal`. These apply only the structural rules, so trailing `.` and trailing space are allowed.
2. **Win32 normalization.** Win32 path normalization strips trailing dots and spaces from path components. `store\acme\foo.` therefore resolves to `store\acme\foo`.
3. **Wrong pack deleted.** For `nono remove acme/foo.`:
   - `install_dir.exists()` is true when the valid pack `acme/foo` exists.
   - `fs::remove_dir_all(&install_dir)` (`package_cmd.rs:124`) deletes **acme/foo**.
   - `remove_package_from_lockfile` removes the key `acme/foo.`, which does not exist.
4. **Leftover state.** `acme/foo` keeps its lockfile entry but has no install directory.

The canonical containment check does not catch this, because the target really is inside the store. D-06 asks for removal to remain *possible*, not for one name to alias another.

**Fix:** In the removal path on Windows, refuse to act on a name whose normalized form differs from the literal form. Alternatively, compare `fs::canonicalize(&install_dir)`'s final component, case-insensitively, against the requested name:

```rust
#[cfg(windows)]
if value.ends_with('.') || value.ends_with(' ') {
    return Err(component_error(label, value,
        "trailing '.' or space aliases another name on Windows; remove it by its on-disk name"));
}
```

Alternatively, perform the delete through a `\\?\` verbatim path built from the read_dir entry name.

### WR-02: The finalize wrapper reports every rollback or snapshot failure as "audit finalization failed, session unrecorded"

**File:** `crates/nono-cli/src/supervised_runtime.rs:45-71`, `crates/nono-cli/src/output.rs:1829-1840`
**Issue:** `finalize_reporting_exit_code` wraps all of `finalize_supervised_exit`. That covers more than the audit ledger:

- `manager.create_incremental(&baseline)?` (the rollback snapshot);
- `write_audit_attestation`;
- `save_session_metadata`;
- the network-events lock.

**Consequences:**

- A rollback snapshot failure, including a "Rollback budget exceeded" error from the walker, is printed as `audit finalization failed, session unrecorded` even when audit is disabled (`audit_recorder: None`).
- The rollback review prompt (`rollback_ui::review_and_restore`) is silently skipped, because the error short-circuits before it. The user is never told that their rollback snapshot was not taken.
- Before this phase the same errors propagated with `?` and printed their own message. Now they are folded into one misleading line.
- When the child exits non-zero, the error is reduced to a single stderr line while the child's code is returned.

**Fix:** Separate the audit-ledger finalization from the rollback snapshot and metadata steps. Map only ledger, attestation and session-metadata failures to `FINALIZATION_FAILURE_EXIT_CODE` with the "session unrecorded" line. Report rollback snapshot failures with their own message, for example `rollback snapshot failed: {e}; changes from this session cannot be rolled back`. At minimum, make the wording match the condition:

```rust
let label = if ctx.audit_recorder.is_some() || ctx.audit_state.is_some() {
    "audit finalization failed, session unrecorded"
} else {
    "session finalization failed (rollback snapshot not saved)"
};
```

### WR-03: The session continues after a strict-append failure, but a partially written ledger line corrupts every later record

**File:** `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:2236-2266`; `crates/nono/src/audit.rs:636-643`
**Issue:**

1. **The new D-07 path.** When `strict_append` fails, the request is denied but the supervisor loop keeps serving the child.
2. **No rollback of partial writes.** `append_event` writes the record and then `"\n"` with separate `write_all` calls. If the first succeeds and the second (or the flush) fails, for example on a transient disk-full, the file holds an unterminated record.
3. **Corruption.** The chain state is not advanced, so the *next* successful append is concatenated onto the partial line. That produces an unparseable record. Every later approved grant is written into a ledger that `audit verify` rejects as a whole.

The ledger still fails closed at verify time. However, audit-before-act was meant to guarantee that every brokered handle has a valid preceding record, and after the first partial write that guarantee no longer holds.

**Fix:** Do one of the following:

- After the first strict-append failure, latch the recorder as failed so that every later approved request is denied for the rest of the session.
- Or make `append_event` atomic per record: build `line + b"\n"` into one buffer, write it once, and on error truncate the file back to its pre-write length with `set_len`.

### WR-04: `$WORKDIR`-anchored hook scripts sit in an agent-writable directory and run unsandboxed

**File:** `crates/nono-cli/src/profile/mod.rs:4587-4660`; call sites `hook_runtime.rs:83-84,149-150`, `hook_runtime_windows.rs:100-101,168-169`; execution at `execution_runtime.rs:341-346,754-757`
**Issue:** D-15 makes `$WORKDIR/...` the portable, idiomatic form for session-hook paths. The workdir is normally granted read-write to the sandboxed agent. `validate_hook_script` / `validate_hook_script_windows` check that the path is absolute, that it is a regular file, that the owner is the current user (or root), and that it is not world-writable.

**The gap:**

- A file written or modified by the sandboxed child is owned by the same user, so it passes every one of those checks.
- The before-hook runs before the sandbox is applied (`execution_runtime.rs:341`). The after-hook runs in the unsandboxed supervisor.
- A profile using `$WORKDIR/.nono/hooks/x.sh` therefore lets the agent rewrite code that nono then runs unsandboxed: in this session's after-hook, or in the next session's before-hook.
- It also runs whatever an untrusted cloned repository ships at that path.

Pack-sourced hooks are protected, because `verify_profile_packs` requires them to sit inside the pack install directory. User and project profiles are not.

This is not a path *escape* (absolute paths were already allowed), but the feature makes the hazardous layout the default one.

**Fix:** Reject an expanded hook script that lies under any writable capability path. Comparing against the workdir with `Path::starts_with` after canonicalizing both sides is the minimum. Alternatively, restrict `$WORKDIR` expansion to before-hooks and require the script to be unmodified since session start (hash it at session start, compare before the after-hook). At least document the hazard and warn when the expanded script is inside the workdir.

### WR-05: The audit summary dedupes on a `request_id` the child controls, so it can hide an Approved decision

**File:** `crates/nono-cli/src/audit_commands.rs:107-131` (used at `:598`, `:738`)
**Issue:** `dedupe_capability_decisions_by_request_id` keeps only the *last* event for each `request_id`. The id is chosen by the sandboxed child.

- The supervisor's replay guard (`supervisor.rs:2071-2087`) records a Denied event with the **same** `request_id` when the child resends one.
- So a child can follow an approved request `R` with a replay of `R`. `nono audit show` then counts one decision instead of two, and the surviving event is the Denied replay.
- The deduplication was meant only to collapse the Approved-then-compensating-Denied pair from OQ-1.

**Fix:** Collapse only the specific OQ-1 pair: a pre-act Approved event (no `reject_stage`) immediately followed, for the same `request_id`, by a Denied event whose reason starts with `broker failed:`. A cleaner option is to tag the compensating event explicitly, for example `compensates: <sequence>`, and dedupe on that tag. Never drop any other duplicate.

### WR-06: The `extends` name grammar admits `..` and backslash segments on Windows, and the allowed roots include the whole pack store

**File:** `crates/nono-cli/src/profile/mod.rs:3135-3145` (`is_registry_ref`), `:3722-3743`, `:3654-3699` (`extends_target_within_roots`)
**Issue:**

1. **Grammar.** `load_base_profile_raw` accepts any name for which `is_registry_ref` is true. That test only splits on `/` and checks that the string does not *start* with `.`. On Windows, `a/..\..\packages\acme\.hidden\profiles\p` therefore passes. `dir.join(format!("{name}.json"))` then treats `\` as a separator and `..` as traversal.
2. **Roots.** The roots check is the only remaining defense, and its root set includes the entire canonical pack store.
3. **Bypass.** A user or project profile can therefore extend a profile file inside *any* installed pack, including an invalid-named one, as a `Sibling` base. That skips:
   - `find_pack_store_profile`, which holds the D-06 invalid-name fail-closed check;
   - `resolve_store_pack_session_hooks`, which sets provenance;
   - the injection of the pack key into `packs`, which drives `verify_profile_packs`.

**Fix:** Validate each `/`-separated part of a registry-ref `extends` name with `package::validate_package_component`, which rejects `\`, `..` and leading dots. When a resolved base lies under the pack store, route it through `find_pack_store_profile` so that it gets the pack-key injection and verification.

```rust
if is_registry_ref(name) {
    let r = crate::package::parse_package_ref(name)?; // strict grammar
    if r.version.is_some() { /* reject or handle */ }
}
```

### WR-07: The rewritten walker still silently drops unreadable entries, and restore deletes what the baseline missed

**File:** `crates/nono/src/undo/snapshot.rs:985` (`Some(Err(_)) => continue`), `:997-999` (`let Ok(meta) = entry.metadata() else { continue }`); consumer `:347-360`
**Issue:** `walk_tracked` was rewritten under D-10/D-11 but kept the old silent-skip behavior for walk and metadata errors, with no counter and no log.

1. **Baseline gap.** A directory that cannot be read at baseline time, for example a transient sharing violation on Windows or a permission change, is simply absent from `manifest.files`.
2. **Restore deletes it.** If it is readable at restore time, `restore_to` treats every file under it as "created during session" and `fs::remove_file`s it.

D-12 explicitly removed this `filter_map(|e| e.ok())` pattern from `calculate_dir_size` for the size-accounting case, but the more dangerous snapshot and restore case still has it.

**Fix:** Count unreadable entries in `walk_tracked`, the same way `calculate_dir_size_with` does, and record the count in the manifest. In `restore_to`, refuse to delete files that lie under a subtree the baseline could not read, or fail the baseline outright. At minimum, emit `tracing::warn!` for each skipped error.

## Info

### IN-01: New user-facing strings contain long runs of literal spaces from line-continuation whitespace

**File:** `crates/nono-cli/src/output.rs:1835-1837` (it also embeds a raw newline), `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:2253`, `:2256`, `:2372`
**Issue:** This is the same defect as known follow-up #13 (the `client_assertion` message, still present at `profile/mod.rs` `validate_oauth2_auth`), but at new sites. The finalization-failure line, which is a documented user-facing contract, reads `...: {err}          (child exit code ...)`.
**Fix:** Use `\` line continuations, or `concat!`, and `writeln!` instead of an embedded newline.

### IN-02: The `validate_profile_redaction` doc comment took over the `validate_profile_no_proxy` docs

**File:** `crates/nono-cli/src/profile/mod.rs:1772-1788`
**Issue:** The new function was inserted between the existing `///` block, which describes the no_proxy overlap check, and `fn validate_profile_no_proxy`. The old docs now attach to `validate_profile_redaction`, and `validate_profile_no_proxy` has none.
**Fix:** Move the new function above the existing doc block.

### IN-03: Size-based auto-prune is blocked by unreadable entries in the live session

**File:** `crates/nono-cli/src/rollback_runtime.rs:106-136`, `:192`
**Issue:** `plan_size_pruning` returns `Unknown` when `total.unreadable > 0`. An under-counted *total* can only cause under-pruning, which is safe. Over-pruning comes only from an under-counted *candidate*. Including `total.unreadable` lets a single unreadable entry in the alive session block all size-based retention, which goes beyond D-12's intent ("one locked file must not block all cleanup").
**Fix:** Gate only on `candidate_unreadable`, and exclude any individual candidate that has unreadable entries rather than abandoning the whole plan.

### IN-04: `ScrubPolicyDiff.added_env_vars` mixes glob patterns with literal names

**File:** `crates/nono/src/scrub.rs:205-212`
**Issue:** A consumer of the attestation predicate, or of `--json`, cannot tell whether `myapp_*` was a literal name or a pattern. A replay that calls `add_env_var` on it would lose the glob semantics. The wire shape stays stable, which is presumably why it was done this way.
**Fix:** Document the convention ("entries containing `*` are globs"). In a future wire revision, add an `added_env_var_patterns` field.

### IN-05: Windows env case folding is ASCII-only

**File:** `crates/nono/src/env_glob.rs:15-24`
**Issue:** Windows compares environment names with Unicode upper-casing, but `env_var_glob_matches` folds ASCII only. As a result, a deny pattern containing non-ASCII letters does not match a differently-cased non-ASCII variable on Windows. This is marginal in practice.
**Fix:** Use `char::to_uppercase` folding when `case_insensitive` is set, or document the limitation.

### IN-06: Env-pattern validation runs after the Claude Code hooks are installed

**File:** `crates/nono-cli/src/profile_runtime.rs:1063`, `:1075`
**Issue:** `install_profile_hooks` writes to the target app's settings before `validate_profile_env_patterns` fails the run. A profile with a malformed env pattern still leaves its hooks installed.
**Fix:** Call `validate_profile_env_patterns(&profile)?` (and `validate_port_ranges`) before `verify_profile_packs` and `install_profile_hooks`.

---

_Reviewed: 2026-10-17_
_Reviewer: Claude (gsd-code-reviewer)_
_Depth: standard_
