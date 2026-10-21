---
phase: 126-path-semantics-adaptations
round: 3
reviewed: 2026-10-21T12:43:03Z
depth: deep
scope: "git diff 007bfc32..e8fd1d21 -- crates/ (priority 6ab8f384 r2-wr-01, 8fcd790f r2-wr-03, ed49d502 r2-in-04)"
files_reviewed: 9
files_reviewed_list:
  - crates/nono/src/path.rs
  - crates/nono-cli/src/deny_model.rs
  - crates/nono-cli/src/policy.rs
  - crates/nono-cli/src/capability_ext.rs
  - crates/nono-cli/src/sandbox_prepare.rs
  - crates/nono-cli/src/profile/mod.rs
  - crates/nono-cli/src/agent_daemon/deny_groups.rs
  - crates/nono-cli/src/validated_caps.rs
  - crates/nono-cli/tests/deny_overlap_run.rs
findings:
  critical: 5
  warning: 2
  info: 1
  total: 8
status: issues_found
---

# Phase 126: Code Review Report (Round 3)

**Reviewed:** 2026-10-21T12:43:03Z
**Depth:** deep (cross-file, with executable probes)
**Files Reviewed:** 9
**Status:** issues_found

## Summary

The R2 WR-01 fix (6ab8f384) judges link-hop spellings correctly only when the grant is spelled as an absolute, canonical, `..`-free path. All of its tests use exactly that kind of fixture (`canon_dir()` roots, absolute links, junctions with absolute targets). If the grant is spelled any other way that the OS accepts, the hop location and the spelling are compared component-wise against a canonical root, and the check fails open. This happens with a relative CLI path, an 8.3 short name, a `..` component, or a chain through a relative link target. The literal-deny hop check (D-13) shares the same root cause, so several of these cases fail open for literal denies too.

Separately, two deny sources do not reach the overlap check:

- Profile `filesystem.deny` is silently ignored by `nono run`, which reads only `policy.add_deny_access`.
- A glob root's existing matches reached through a link inside the root are never expanded. The walk does not follow links, so a grant of the link's target is accepted, while the equivalent literal deny refuses.

The 8fcd790f (raw-vs-expanded) change is sound as a gate. I found no source where a raw literal becomes a glob, or where a raw glob is weakened. The residual is an availability and contract issue (WR-01). The ed49d502 daemon predicate change is correct: the daemon judges the raw entry before `expand_path`, the same as the CLI.

**Evidence method.** I ran probes from the scratchpad only. They used a scratch crate that `#[path]`-includes the unmodified `deny_model.rs` against the unmodified `nono-sandbox` path walker, and the repo's `target/debug/nono.exe` (built 08:12, after HEAD e8fd1d21 at 08:00) with `--dry-run`. All results below are from Windows 11 with real junctions and directory symlinks. I made no source edits.

## Critical Issues

### CR-01: Hop locations and spellings are the user's raw spelling, compared against a canonical root, so relative and 8.3 spellings bypass both the glob and the literal hop check

**File:** `crates/nono/src/path.rs:309-367` (`collect_link_hops_with` pushes `(prefix.clone(), current.clone())` built from `cap.original`); `crates/nono-cli/src/deny_model.rs:377-379, 391, 435`; origin of the raw spelling: `crates/nono-cli/src/capability_ext.rs:672-715, 1360-1400` (`args.allow`/`--read` are `PathBuf` passed straight to `FsCapability::new_dir`, which stores `original: path.to_path_buf()`)

**Issue:** `FsCapability.original` keeps whatever the caller typed: relative (`app`, `.\app`), 8.3 (`PROJEC~1\app`), or with a non-ASCII case difference. The walk resolves it correctly through the OS, but it records hop locations and spellings in that same raw form. `paths_start_with(loc, deny)`, `glob.matches(loc)` and `glob.may_match_under_dir(spelling)` then compare the raw spelling against a canonical root. A relative path never starts with an absolute root. `PROJEC~1` never equals `projectlongname`. `eq_ignore_ascii_case` does not fold `Ö`/`ö`. So the hop is never seen inside the deny region.

**Concrete failing input (end-to-end, nono.exe, Windows):**
```
proj\app  -> junction -> other\app
profile:  {"policy":{"add_deny_access":["$WORKDIR/*/*.key"]}}
cwd = proj

nono run --profile r3.json --read app            --dry-run -- cmd   => "dry-run sandbox would be applied"   (FAIL-OPEN)
nono run --profile r3.json --read <abs>\proj\app --dry-run -- cmd   => refused "deny glob ... via link"     (control)
```
The child can read and create `proj\app\x.key`, which matches the deny glob. Probe results through `validate_deny_overlaps`:

| Grant spelling | Glob deny | Literal deny `proj` |
|---|---|---|
| `app` (relative) | ACCEPTED | ACCEPTED |
| `.\app` | ACCEPTED | ACCEPTED |
| `<root>\PROJEC~1\app` | ACCEPTED | ACCEPTED |
| `<abs>\projectlongname\app` (control) | REFUSED | REFUSED |

The literal half predates round 2 (D-13). But WR-01's stated contract, "every location a grant is reachable at", is false for it, and the new glob rule inherits the same gap. CONTEXT WPATH-01 explicitly lists 8.3 and junction hops as evasions that must not work.

**Fix:** Make every hop location canonical before it is judged, and make the walk input absolute:
```rust
// path.rs, at the start of collect_link_hops_with
let mut current = std::path::absolute(path).map_err(|e| NonoError::SandboxInit(
    format!("cannot absolutize {}: {e}", path.display())))?;
...
// when a hop is crossed:
let parent = prefix.parent().ok_or_else(|| NonoError::SandboxInit(...))?;
let canon_parent = parent.canonicalize().map_err(|e| NonoError::SandboxInit(...))?; // expands 8.3, case, prior links
let canon_loc = canon_parent.join(prefix.file_name().ok_or_else(...)?);
let tail: PathBuf = components[idx + 1..].iter().collect();
hops.push((canon_loc.clone(), canon_loc.join(&tail)));
```
`std::path::absolute` is stable since 1.79 and the MSRV is 1.82. Add tests with a relative spelling (set cwd under ENV_LOCK), an 8.3 spelling (Windows, skip if 8.3 generation is disabled), and a case-variant spelling, each asserting refusal under both the literal and the glob deny.

### CR-02: On Windows the hop walk follows a link that Win32 never traverses (`x\..` is removed lexically), then silently truncates on NotFound and misses the real hops

**File:** `crates/nono/src/path.rs:314-336` (`Component::ParentDir` is pushed and resolved physically after a link restart; `Err(NotFound) => return Ok(hops)`)

**Issue:** Win32 (`GetFullPathNameW`) removes `x\..` before the object manager sees the path, so `C:\o\x\..\lj` opens `C:\o\lj` and never touches `x`. The walk instead sees `x` as a junction and records a spurious hop. It restarts at `<x target>\..\lj`, gets NotFound, and returns `Ok(hops)`. The real hops `C:\o\lj` and the link it leads to are never recorded. NotFound mid-walk cannot be legitimate here, because `FsCapability::new_*` already canonicalized the same `original`. It means the walk has diverged from the OS, and the walk treats that as "no more hops".

**Concrete failing input (probe, Windows):**
```
outside\x  -> junction -> elsewhere\deep
outside\lj -> junction -> proj\l2
proj\l2    -> junction -> other\app
grant (dir): <root>\outside\x\..\lj        resolved = other\app
hops returned: [ (outside\x, outside\x\..\lj) ]   <- proj\l2 missing
glob deny proj\*\*.key : ACCEPTED   literal deny proj : ACCEPTED   (both FAIL-OPEN)
control: grant proj\l2 directly -> REFUSED under both
```

**Fix:** On Windows, lexically normalize the input the way Win32 does before walking (`std::path::absolute` does this on Windows). On every platform, treat NotFound after the first component as an error once the caller has proven the path exists:
```rust
Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
    return Err(NonoError::SandboxInit(format!(
        "link walk diverged from OS resolution at {} while resolving {}", prefix.display(), path.display())));
}
```
If a missing-path mode is still needed for other callers, keep it as an explicit opt-in, not the default used by `validate_deny_overlaps`.

### CR-03: `..` in a hop spelling makes the glob rule fail open where the literal rule refuses (deferred R2 IN-03 is now reachable from grant spellings)

**File:** `crates/nono-cli/src/deny_model.rs:155-176, 199-232, 259-284` (`normal_component_count` and `relative_after` count raw `Normal` components), `crates/nono/src/path.rs:106-140` (`normalize_verbatim` pops `..` lexically on Windows only), `crates/nono/src/path.rs:351-363` (a relative link target is joined as `prefix.parent().join(target)`, so later spellings carry `..`)

**Issue:** R2 deferred IN-03 when it could only affect the pattern's `original` prefix base. 6ab8f384 now feeds `current`, which contains `..` from relative link targets and from user spellings, into `glob.matches` and `may_match_under_dir`. On Windows, `paths_start_with` resolves `..` lexically and accepts the spelling as under the root. The depth and relative-path computation then counts the raw components (`outside`, `proj`, `l2`), so the matcher evaluates the wrong relative path. On Linux, `Path::starts_with` does not resolve `..` at all, so `/x/outside/../proj/l2` is never under `/x/proj`. Both the literal and the glob checks fail open there (code read; `..` after a symlink is physical on Linux, so lexical normalization is not a valid fix there).

**Concrete failing input (probe, Windows):**
```
outside\l1 -> symlink (relative) -> ..\proj\l2
proj\l2    -> junction -> other\app
grant (dir): <root>\outside\l1
hops: [(outside\l1, outside\l1), (outside\..\proj\l2, outside\..\proj\l2)]
glob deny proj\*\*.key : ACCEPTED (FAIL-OPEN)    literal deny proj : REFUSED
```
The same root cause also gives `proj\app\..\app` → ACCEPTED under the glob (a single junction `proj\app -> other\app`, glob `proj\*\*.key`). This directly contradicts `literal_and_glob_checks_agree_on_directory_link_hops`. That test only exercises canonical, `..`-free spellings.

**Fix:** Close this in the producer (CR-01's canonical `hop location + tail`, with `..` resolved physically by canonicalizing the hop parent). Also harden the matcher so it fails closed on any candidate it cannot count reliably:
```rust
// deny_model.rs, at the top of matches_with and may_match_under_dir_with
if candidate.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
    return true; // cannot evaluate lexically; refuse
}
```
Add a Unix test (`cross test`) with a relative symlink chain, and a Windows test with the two inputs above, asserting that literal and glob agree.

### CR-04: Glob deny matches reachable only through a link inside the glob root are never denied when the grant is spelled at the link target

**File:** `crates/nono-cli/src/policy.rs:970-980` (`walk_glob_matches`: "Bounded, link-non-following walk"), `crates/nono-cli/src/deny_model.rs:312-334, 368-379` (hops are collected only from the grant's own spelling)

**Issue:** R2 WR-01 noted that "the expansion walk does not follow links, so existing matches through the link were never made literal either". 6ab8f384 only fixed the spelling side. If a link `proj\app -> other\app` exists inside the glob root and the user grants `other\app` directly, then:

- no hop is crossed;
- the resolved location is outside the root;
- the walk never expanded `proj\app\secrets\a.key`.

The file exists at launch, matches the glob, and is exposed. The literal deny for the same path refuses, because `add_deny_access_rules` resolves the link target.

**Concrete failing input (end-to-end, nono.exe, Windows):**
```
proj\app -> junction -> other\app ; other\app\secrets\a.key exists
profile g2: {"policy":{"add_deny_access":["$WORKDIR/*/secrets/*.key"]}}   cwd=proj
nono run --profile g2.json --read <abs>\other\app --dry-run   => "dry-run sandbox would be applied"  (FAIL-OPEN)
profile l2: {"policy":{"add_deny_access":["$WORKDIR/app/secrets/a.key"]}}
nono run --profile l2.json --read <abs>\other\app --dry-run   => refused "overlaps allowed parent"    (literal mirror)
```

**Fix:** Pick one of the following and document it next to D-13:

1. **Expand links in the walk.** Let `walk_glob_matches` follow links, bounded by the same `MAX_SYMLINK_HOPS` and cycle detection. Each match is pushed through `add_deny_access_rules`, so its target is resolved. Then treat every link found under the root as an additional glob root: its canonical target plus the remaining pattern. The resolved-location check then sees `other\app` as inside a root.
2. **Refuse instead.** Refuse to start when the walk meets any link under a glob root (fail closed). Name the link in the error.

Option 2 is the minimal change that is consistent with "refuse rather than skip".

### CR-05: Profile `filesystem.deny` is silently ignored by `nono run` (only `policy.add_deny_access` reaches the DenySet)

**File:** `crates/nono-cli/src/capability_ext.rs:1133-1160` (`from_profile` iterates `profile.policy.add_deny_access` only; `profile.filesystem.deny` has no runtime consumer in the CLI); compare `crates/nono-cli/src/agent_daemon/deny_groups.rs:240-247` (the daemon DOES apply `filesystem.deny`) and `crates/nono-cli/src/policy.rs:3240-3250` (the daemon-parity test manually adds `profile.filesystem.deny` to the CLI side, which hides the gap)

**Issue:** `filesystem.deny` is the canonical deny key in the profile schema (`profile/mod.rs:657-661`). Profile load validates it (`validate_path_pattern_entries`). Phase 126 docs (99a63759, `docs/cli/features/profile-authoring.mdx:331`) say it is enforced with glob support on Windows and Linux, and the daemon resolver applies it. The CLI never adds it to the DenySet, so a user profile's `filesystem.deny` has no effect under `nono run`: no Seatbelt deny on macOS, and no overlap refusal on Linux or Windows. Upstream consumed `profile.filesystem.deny` in `from_profile` (`436ecc0e~1:capability_ext.rs:1009`). The fork's `from_profile` does not.

**Concrete failing input (end-to-end, nono.exe, Windows):**
```
proj\secret exists
fsdeny.json  {"filesystem":{"deny":["$WORKDIR/secret"]}}      --read <abs>\proj  => dry-run applied (FAIL-OPEN)
fsabs.json   {"filesystem":{"deny":["<abs>/proj/secret"]}}    --read <abs>\proj  => dry-run applied (FAIL-OPEN)
poldeny.json {"policy":{"add_deny_access":["$WORKDIR/secret"]}} --read <abs>\proj => refused (2 conflicts)
```

**Fix:** In `from_profile`, route both lists through the same per-raw loop:
```rust
for raw in profile.filesystem.deny.iter().chain(&profile.policy.add_deny_access) {
    let expanded = expand_dynamic_tokens(std::slice::from_ref(raw), Some(workdir), &token_scope, TokenListKind::Deny)?;
    for t in &expanded { /* expand_profile_path + add_expanded_deny_entry(raw, ...) */ }
}
```
Change the daemon-parity test to build the CLI side through `CapabilitySet::from_profile`, not hand-chained lists, so it measures the real CLI behavior. Add an e2e test in `tests/deny_overlap_run.rs` with a `filesystem.deny` profile.

## Warnings

### WR-01: R2 WR-03's "expanded text is literal" contract does not hold for glob entries; an expanded `*` or `[ ]` moves the root or refuses

**File:** `crates/nono-cli/src/policy.rs:851-877`

**Issue:** For a raw glob entry, `split_literal_prefix` runs on the expanded `pattern` and splits at the first `*`, wherever that `*` came from. Take `WORKDIR=/home/u/a*b` with raw `$WORKDIR/secrets/*.key`:

- The pattern becomes `/home/u/a*b/secrets/*.key`.
- The root becomes `/home/u` and the remainder `a*b/secrets/*.key`.
- The deny now covers `/home/u/aXb/...`.
- `--allow-cwd`, or any grant of the workdir, always refuses: depth 1 < 3 segments.

With `WORKDIR=/home/u/x*[1]`, `compile_remainder` refuses the entry outright. Both outcomes fail closed, so this is not a security hole. But the new doc comment ("expanded text that lands in the wildcard remainder is compiled and refused", "a '*' that only comes from expansion does not make a literal raw entry a glob") promises more than the code delivers. The test `expanded_deny_entry_judges_glob_syntax_on_raw_only` only covers `*` in the literal-entry case.

**Fix:** Split on the raw entry's first `*`, translated into the expansion: expand the raw literal prefix separately and use its expansion as the root. Otherwise, refuse with a clear message when the expansion contains `*` before the raw wildcard. Add a test for each.

### WR-02: The WR-01 regression tests cannot detect the spelling class they claim to close

**File:** `crates/nono-cli/src/deny_model.rs:1032-1144`, `crates/nono/src/path.rs:665-686`

**Issue:** `hop_fixture` gives the grant only as an absolute, canonical, `..`-free path with an absolute link target. `link_hop_spellings_pair_each_hop_with_the_path_through_it` asserts `paths_start_with(spelling, hop)`, which also holds for broken spellings. CR-01, CR-02 and CR-03 all pass the existing suite. This is the "perturbation proof on every discovery test" gap from the P117 lesson: none of the tests varies the spelling.

**Fix:** Parameterize the fixture over spellings: absolute, relative (under ENV_LOCK with cwd save/restore), `x\..` (Windows), relative-target symlink chain (Unix), and 8.3 (Windows, skip if disabled). Assert literal == glob == REFUSES for each.

## Info

### IN-01: OVERLAP_REMEDY tells the user to "exclude the group that contributes the deny" even when the deny comes from a profile or manifest entry

**File:** `crates/nono-cli/src/deny_model.rs:486-491`

**Issue:** For `policy.add_deny_access` or a `--config` manifest deny, there is no group to exclude, and the conflict line does not name the deny's source.

**Fix:** Include the deny's source (group name, profile, manifest) in each conflict line, and phrase the remedy for each source.

## Checked and found sound

- **Hop cap:** `hops.len() >= MAX_SYMLINK_HOPS` errors before the push, and the error propagates via `?` into `validate_deny_overlaps`. A self-cycle reaches the cap and fails closed. Non-SYMLINK/MOUNT_POINT name surrogates are refused because `read_link` fails.
- **Callers:** `validate_deny_overlaps` is the only consumer of `glob_roots`. No launch path still calls the old point predicate, and revalidation carries `glob_roots` (`sandbox_prepare.rs:718`).
- **8fcd790f sources:**
  - Groups pass the raw `policy.json` text, which is expanded inside `add_deny_entry_inner`.
  - The profile path judges each raw entry.
  - The manifest snapshots the raw entries before in-place expansion and checks their length.
  - The daemon judges the raw entry before `expand_path`.
  - No source turns a raw literal into a glob, or weakens a raw glob.
- **ed49d502:** the shared predicates are identical to the three previous copies, plus `}` for the daemon. The daemon accepting a `\\?\` entry is correct, because `windows_path_syntax_violation` still runs after expansion.

---

_Reviewed: 2026-10-21T12:43:03Z_
_Reviewer: Claude (gsd-code-reviewer)_
_Depth: deep_
