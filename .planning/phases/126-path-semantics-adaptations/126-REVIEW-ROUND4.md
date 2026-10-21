---
phase: 126-path-semantics-adaptations
round: 4
reviewed: 2026-10-21T21:09:00Z
depth: deep
scope: "git diff e8fd1d21..c1497fa4 -- crates/ (round-3 fixes 691ee646..c1497fa4)"
files_reviewed: 5
files_reviewed_list:
  - crates/nono/src/path.rs
  - crates/nono-cli/src/deny_model.rs
  - crates/nono-cli/src/policy.rs
  - crates/nono-cli/src/capability_ext.rs
  - crates/nono-cli/tests/deny_overlap_run.rs
findings:
  critical: 1
  warning: 7
  info: 3
  total: 11
status: issues_found
---

# Phase 126: Code Review Report (Round 4)

**Reviewed:** 2026-10-21T21:09:00Z
**Depth:** deep (cross-file, with executable probes)
**Files Reviewed:** 5
**Status:** issues_found

## Summary

I tested whether each round-3 class is closed, not whether the round-3 repros pass.

**Mostly closed.** Win32 local spellings through a link in a literal deny region all refuse end to end on the current binary (`target/debug/nono.exe`, rebuilt at HEAD c1497fa4). The spellings tested were:

- relative, `.\`, `..\` from a sibling directory;
- a trailing separator, forward slashes, `app\.`;
- drive-relative `C:app`;
- a trailing dot or trailing space on the link name;
- `\\?\` and `\\.\` prefixes;
- lower case, and 8.3 short names (8.3 is generated on this host).

CR-05 (`filesystem.deny`) is wired, including `extends` merging. The daemon refuses glob entries, so CR-04 is CLI-only by design. The new FFI (`windows_entry_final_path`) is sound:

- the handle is owned by a `File` that outlives the call;
- the buffer-growth logic is correct, because the success return excludes the NUL and a too-small return includes it;
- a 0 return maps to `last_os_error`, which fails closed.

**Not closed.** One spelling family the OS accepts is not handled: UNC aliases of a local volume (`\\localhost\C$\…`, `\\127.0.0.1\C$\…`, `\\?\UNC\localhost\C$\…`). Canonical forms are still not unique per object. This defeats the literal check, the glob check and the CR-04 derived roots, and a live run labels the real directory (CR-01).

**Fixer's known gap (literal directory deny with a link inside).** Confirmed. Rated WARNING, with the asymmetry spelled out (WR-01).

**New availability regression.** The CR-04 40-link cap refuses ordinary pnpm-style workspaces (WR-02).

**Method.** All probes were run from the scratchpad (`…\scratchpad\r4\probe*.ps1|sh`) against a freshly rebuilt `nono.exe`, using real junctions. I made no source edits and ran no git checkout or restore. Unix behaviour was checked by code read only: the cross container has no Landlock.

## Critical Issues

### CR-01: UNC loopback spellings of a local path bypass every deny-overlap check (literal, glob and CR-04 derived roots); the grant is then applied to the real object

**File:** `crates/nono-cli/src/deny_model.rs:394-520` (all comparisons are `paths_start_with`/`paths_eq` on path text); `crates/nono/src/path.rs:532-581` (`GetFinalPathNameByHandleW(... VOLUME_NAME_DOS)` returns `\\?\UNC\localhost\C$\…` for a handle opened through SMB loopback); the grant side `FsCapability::new_*` canonicalizes to that same UNC form.

**Issue:** The round-3 contract says every grant spelling the OS accepts resolves to one canonical form before comparison. A loopback admin-share spelling breaks this:

- It canonicalizes to `\\?\UNC\localhost\C$\<path>`.
- Every deny root is `\\?\C:\<path>`.
- No component-wise comparison relates the two.
- Grants are not passed through `windows_path_syntax_violation` (that gate only checks deny entries), and D-12 only refuses *unresolvable* UNC deny roots.

**Probe results (nono.exe, `--dry-run`, Windows 11):**

| Deny | Grant | Result |
|---|---|---|
| literal `<B>/proj/secret` | `<B>\proj` (control) | REFUSED |
| literal `<B>/proj/secret` | `\\localhost\C$\<B>\proj` | **ACCEPTED** |
| literal `<B>/proj/secret` | `\\127.0.0.1\C$\<B>\proj` | **ACCEPTED** |
| literal `<B>/proj/secret` | `\\?\UNC\localhost\C$\<B>\proj` | **ACCEPTED** |
| glob `<B>/proj/*/secrets/*.key` (`proj\app` -> `other\app`) | `<B>\other\app` (control) | REFUSED |
| same glob | `\\localhost\C$\<B>\other\app` | **ACCEPTED** |

**Live run (probe5.ps1):** `nono run --profile p.json --allow <B>\work --read \\localhost\C$\<B>\proj -- cmd ...`

- The run passed the deny gate and reached "Applying sandbox...".
- Before the run, `icacls <B>\proj` showed no mandatory label. After the run it showed `Mandatory Label\Low Mandatory Level:(NW,NX)`.
- The grant was therefore applied to the real local directory that contains the denied `proj\secret`.
- The child then hung, which is the known no-console hang. So the file read itself was not observed.
- The refuse-to-start guarantee for `proj\secret` was not met.

The literal-hop form `\\localhost\C$\…\proj\app` happens to refuse ("link walk diverged"), because SMB resolves the junction server-side. That is incidental, not a guard.

**Fix:**
- Preferred: compare objects by identity, not by text. For every deny root and grant location, record `(VolumeSerialNumber, FileId)` from `GetFileInformationByHandleEx(FileIdInfo)`, and decide ancestry by walking parents by identity.
- Minimal: fail closed. On Windows, refuse any grant whose canonical form starts with `\\?\UNC\` or `\\` while the deny set is non-empty, naming the grant: "UNC grants cannot be judged against local denies".
- Add UNC loopback rows (literal, glob and CR-04) to `spelling_class_mirror_table_literal_equals_glob`. Skip them if `\\localhost\C$` is unreachable, which is non-admin dependent.

## Warnings

### WR-01: A literal directory deny does not cover links inside it (fixer's known gap): confirmed; literal and glob now disagree

**File:** `crates/nono-cli/src/policy.rs` (`add_deny_access_rules`: the literal path is canonicalized, and its subtree is never walked); `crates/nono-cli/src/deny_model.rs:452-500`

**Issue:** `proj\app` is a junction to `other\app`. With the literal deny `proj`:

- `--read <B>\other\app` is **ACCEPTED** (probe1, probe6).
- `--read <B>\proj\app`, in any spelling, is REFUSED.

With the glob `proj/*/secrets/*.key`, the same target grant is REFUSED (CR-04). So the round-3 class work on hop spellings for *literal* denies is a speed bump: the exposure it blocks (the region's content reached through a link) is available by spelling the target directly.

This matches OS semantics. Landlock, Seatbelt and IL labels all judge the resolved object, so the literal rule never covered link-reached content on any platform. Only the glob now uses name-reachability semantics.

It is not a regression, and it is fail-closed in the stricter direction. But the two mirrors now encode different contracts for the same shape.

**Fix:** Pick one contract and document it next to D-13. Either:
- walk literal directory denies for links at launch (bounded like `walk_glob_matches`, refusing on cap overflow) and add each link target as a derived literal deny; or
- state explicitly that deny is physical-object scoped. Then the CR-04 derivation for globs becomes optional, and `GlobDenyRoot.via_link` is a deliberate extension rather than a mirror.

### WR-02: The CR-04 cap of 40 derived roots refuses to start on ordinary pnpm-style workspaces, even with no overlapping grant

**File:** `crates/nono-cli/src/policy.rs:1142-1222` (`expand_glob_links`, `seen.len() > MAX_SYMLINK_HOPS`)

**Issue:** For a `**` pattern every directory link under the root has non-empty states, and each distinct target counts toward the cap. That includes links whose target is *inside the same root*, which the original `**` root already covers at the target's real location.

Probe7:
- 41 junctions `ws\node_modules\pkgN -> ws\node_modules\.pnpm\pkgN@1.0.0\node_modules\pkgN`.
- Profile `$WORKDIR/**/.env`, grant `--read <B>\unrelated`.
- Result: `glob deny entry ".../ws/**/.env": more than 40 directory links under its root could lead to a match; refusing`.

The same profile ran before round 3. pnpm, Bazel, venvs (`lib64 -> lib`) and monorepos with workspace links all exceed 40 links. The behaviour is fail-closed, but it is a real availability regression for a typical use of `**` globs.

**Fix:** Skip a link when the derived rule is subsumed by an existing root. If the target is under the canonical root of the current rule and the remaining pattern starts with `**`, the parent rule already covers every real location. Count only non-subsumed derived roots against the cap, and add a pnpm-shaped test.

### WR-03: The link walk's divergence guard checks against its own normalized input, so it cannot detect an `os_walk_form` error

**File:** `crates/nono/src/path.rs:318-319, 391-413, 421-436`

**Issue:** The guard compares `canonicalize(current)` with `canonicalize(start)`, where `start = os_walk_form(path)`. It does not compare against `canonicalize(path)` or `cap.resolved`. `os_walk_form` strips `\\?\` and then re-parses the path through Win32, which removes trailing dots and spaces. In verbatim form, `\\?\C:\D\lnk.` and `C:\D\lnk` are distinct names. If both exist (one a junction, one a plain directory), the walk inspects the plain directory and finds no hop. Both canonicalizations agree, so the guard passes.

The caller-side "now resolves" check uses `cap.original`, not the walk start, so it does not catch this either. I could not build the fixture with `mklink` on this host, so this is code-read only. The exposure is also bounded by WR-01 (spelling the target directly is accepted anyway).

**Fix:** In `collect_link_hops_with`, compare the walk end with `path.canonicalize()` (the caller's own spelling), not with `start`. Alternatively, refuse a verbatim input whose stripped form differs under `GetFullPathNameW`, such as trailing `.` or space, or reserved device names.

### WR-04: TOCTOU between the overlap check and label application is unguarded

**File:** `crates/nono-cli/src/deny_model.rs:412-433` (canonicalization at check time); `crates/nono/src/sandbox/windows.rs:1005-1095` (`SetNamedSecurityInfoW` by path, which follows reparse points)

**Issue:** The check judges canonical paths and link hops at time T0. Labels are applied later, by path string. Another same-user process can replace a component of `cap.resolved` with a junction between check and apply. The label then lands on an object that was never judged, which may be inside a deny region. Nothing re-validates, and nothing applies the label by handle.

**Fix:** Open each grant with `FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT` at check time and hold the handle. Verify that its `FileId` equals the one judged, and apply the label with `SetSecurityInfo` on that handle.

### WR-05: Unix: any grant spelled with `..` after a link refuses under every deny, and on Linux built-in groups make this every run

**File:** `crates/nono-cli/src/deny_model.rs:431-449`; `crates/nono/src/path.rs:494-500` (the Unix tail is kept raw)

**Issue:** The CR-03 Unix layer refuses outright instead of resolving physically. Built-in groups always contribute denies on Linux, so the check never takes the empty-deny early return. As a result, `--read ./node_modules/pkg/../x` (where pkg is a pnpm symlink) refuses with "cannot be judged", even when it is unrelated to any deny. The walk already resolves `..` physically. Only the recorded spelling keeps it.

**Fix:** Build the Unix spelling from the physical resolution. Canonicalize `location.join(tail_up_to_last_parentdir)` and append the remaining normal components. Then judge it like any other spelling. Keep refusal only as the fallback when canonicalization fails.

### WR-06: The new 60s `run_nono` bound can deadlock and is not a real bound

**File:** `crates/nono-cli/tests/deny_overlap_run.rs:65-91`

**Issue:** There are two problems:

1. stdout and stderr are piped but not drained while polling `try_wait`. A refusal with several conflict lines plus the remedy paragraph is already about 1.6 KB. If nono writes more than the pipe buffer, it blocks on write, never exits, and the test fails as a "timeout" (a false RED).
2. On timeout, `child.kill()` terminates only nono. A sandboxed grandchild that inherited the pipe handles keeps them open, so `wait_with_output()` blocks until EOF. That is the original hang this helper was meant to bound.

**Fix:** Drain both pipes on reader threads from the start, and join them with a timeout. Kill the process tree on timeout, either with a Job Object that has `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` for the test child or with `taskkill /T /F`.

### WR-07: The spelling-table test mutates process-global cwd in the parallel `nono` test binary

**File:** `crates/nono-cli/src/policy.rs:6222-6400` (`spelling_class_mirror_table_literal_equals_glob`, `CwdGuard`)

**Issue:** The cwd is changed under `ENV_LOCK`, but cwd is process-global and is read by about 39 `current_dir()` sites in nono-cli. Some are reached by tests that do not take `ENV_LOCK`: `--allow-cwd` resolution, `dynamic_tokens`, and `validate_deny_overlaps`'s new `cap.original.canonicalize()` for relative grants. Any of those running concurrently resolves against the tempdir region. This is the same hazard class CLAUDE.md calls out for env vars.

**Fix:** Run the relative-spelling rows in a subprocess (e.g. a `#[test]` that re-executes with `--exact` and a cwd), or move them into the `deny_overlap_run` e2e test, which already sets `current_dir` per process.

## Info

### IN-01: The schema-key guard can fail only for a narrow class

**File:** `crates/nono-cli/src/capability_ext.rs:2310-2357`

**Issue:** It serializes `Profile::default()`, so it misses:
- keys under `Option` sections (`environment`, `open_urls` serialize as `null`);
- keys behind `skip_serializing_if`;
- path-deny lists whose name lacks "deny" (`never_grant`, `protect`, ...).

It does fail for a new non-optional `*deny*` array, so it is not vacuous.

**Fix:** Walk the JSON schema (`data/nono-profile.schema.json`) instead of a serialized default, and classify by `x-path-deny` metadata rather than by name.

### IN-02: The Linux launch-time warning lost its line continuation

**File:** `crates/nono-cli/src/policy.rs:880-883`

**Issue:** The message now contains `"after          launch"`: the `\` continuation became literal spaces when the block moved.

**Fix:** Restore `\` at the line end.

### IN-03: `bypass_protection` lifts a primary glob root but not its CR-04 derived roots or derived literal denies

**File:** `crates/nono-cli/src/policy.rs:1866-1877`

**Issue:** `retain_glob_roots` tests only `g.root` against the bypassed path. If you bypass `proj`, derived roots rooted at `other/app` (`via_link = proj/app`) and literal denies of existing matches under `other/app` stay in place, so the bypass is partially ineffective. This fails closed, but it is inconsistent.

**Fix:** Also lift a root whose `via_link` lies under the bypassed path. Track which literal denies came from a derived root so they are lifted together.

## Checked and found sound

- **CR-05:** `profile_deny_sources` feeds both lists through the raw gate, and `merge_profiles` dedup-appends `filesystem.deny` across `extends`. No built-in profile uses `filesystem.deny`, so enabling it on macOS changes no built-in behaviour. The daemon-parity test now goes through `from_profile`. The daemon resolves both lists and refuses globs.
- **WR-01 (r3):** the `*` count check compares raw (pre-expansion, including group text) with the expansion. A raw literal with an expanded `*` stays literal, and a `*` added by expansion to a glob refuses. I found no under-refusal path.
- **CR-04 mechanics:**
  - the `glob_states_after` NFA handles `**` zero-width closure;
  - file links yield `None`;
  - cycles terminate on `(target, rest)` dedup;
  - a `*` in a Unix target name refuses;
  - a dangling link is extended fail-closed;
  - a literal rest is denied literally.
- **FFI (`windows_entry_final_path`):** the SAFETY comment is accurate, the handle lifetime is correct, buffer growth is bounded to 3 tries, and errors propagate as `SandboxInit`, which fails closed.
- **Spelling coverage (Windows, literal hop):** all 11 local spellings in probe6 refuse. The direct link-target control is accepted (WR-01).

---

_Reviewed: 2026-10-21T21:09:00Z_
_Reviewer: Claude (gsd-code-reviewer)_
_Depth: deep_
