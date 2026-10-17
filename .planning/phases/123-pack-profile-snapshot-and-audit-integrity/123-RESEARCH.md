# Phase 123: Pack, Profile, Snapshot, and Audit Integrity - Research

**Researched:** 2026-10-17
**Domain:** Rust CLI/core hardening: path containment, dir-size honesty, snapshot-walk reparse handling, audit ordering/exit codes, golden wire vectors, profile/glob/hook parity absorbs (Windows-first, Unix cross-target)
**Confidence:** HIGH on fork-state findings (every claim below was grep- or run-verified in this session); MEDIUM on the exit-code value and the two design choices flagged as Open Questions.

<user_constraints>
## User Constraints (from CONTEXT.md)

### Locked Decisions

#### Carried forward (already decided; do not re-ask)
- **D-01:** The Phase 122 D-04 process rules apply unchanged:
  - Every new test is RED on the pre-change fork, and gets a perturbation proof.
  - Perturbation runs are sequential. Nothing edits `crates/` while one is running.
  - Cfg-gated Unix code gets cross-target clippy on both targets (`cross` for linux-gnu; `cargo-zigbuild` for darwin with `SDKROOT` unset).
  - Every test selector must run at least one test. The real package names are `nono-sandbox`, `nono-sandbox-proxy` and `nono-sandbox-cli` (use `--bin nono`).
  - `.planning/` text describes only the fork's behaviour.
  - Never run the `gsd-sdk` STATE/ROADMAP writers.
- **D-02:** A malformed security-relevant entry is a fatal error that names the entry (Phase 122 D-06, CLAUDE.md "configuration load failures must be fatal").
- **D-03:** The Phase 122 hostname grammar is final: `host`, `*.domain` and `[v6]`, with `:port` on deny entries only. This phase does not reopen it (see D-14).

#### Pack name grammar and containment (INTEG-01, #1896)
- **D-04:** **Windows-safe component grammar, on every platform.** In addition to the existing character set (`[A-Za-z0-9._-]`), `validate_package_component` rejects:
  - `.` and `..`;
  - a leading dot;
  - a trailing dot or trailing space;
  - Windows reserved device names (CON, NUL, AUX, PRN, COM1-9, LPT1-9), case-insensitive, including when followed by an extension (`nul.txt`).

  A pack name means the same thing on every OS.
- **D-05:** **Two checks, defense in depth.**
  - The grammar rejects bad names up front.
  - `package_install_dir`, or one shared helper that every install, remove or update path uses, also proves containment. It does this by comparing `Path::starts_with` components of the joined install dir against the canonicalized store root. Never a string prefix.

  The check must hold even when the store root is itself a link or junction.
- **D-06:** **An already-installed pack with a now-invalid name fails closed when used.** Loading it, updating it, or resolving a profile from it errors and names the pack and the rule. Removing the pack stays possible, so the user can clean up. Nothing is auto-deleted or quarantined.

#### Audit failure semantics (INTEG-04, #2010, #1596, #1804)
- **D-07:** **Audit before act, fail closed.** If the audit record of an approval-backend decision cannot be written *before* the file operation, the operation is denied. The child sees a denial, and the supervisor reports the audit-write failure. An action that cannot be audited does not happen.
- **D-08:** **Dedicated finalization-failure exit code.** Adopt #1596's `FINALIZATION_FAILURE_EXIT_CODE` / `FinalizeOutcome` wiring.
  - The researcher confirms the numeric value. It must not collide with the fork's existing exit codes, or with Windows child exit codes such as NTSTATUS-style values.
  - The code is documented.
  - A stderr line states that the session is unrecorded.
- **D-09:** **Precedence: the child's own exit code wins when it is non-zero.**
  - The finalization code is used only when the child succeeded.
  - If both failed, nono returns the child's code and still prints the loud "audit finalization failed, session unrecorded" stderr line.
  - This matches #1804 (a save-prompt failure must not override the child's exit code).

#### Links and reparse points (INTEG-02, INTEG-03, #1536)
- **D-10:** **Every reparse point is "do not traverse".** On Windows, the snapshot/undo walker does not descend into, or read through, any entry with `FILE_ATTRIBUTE_REPARSE_POINT`. That includes symlinks, junctions, mount points, OneDrive/cloud placeholders and dedup files. Unix applies the symlink equivalent.
  - The scout found that the walker uses `follow_links(false)` but then calls `path.is_file()`, which follows links (`crates/nono/src/undo/snapshot.rs:397-414`, `:765`, `:837`). The researcher must check every type test in the walk.
  - The researcher must also verify how `walkdir` and std classify junctions on Windows. Do not assume they report as symlinks.
- **D-11:** **Record the link, not its target.** A link or reparse point inside the tracked root is captured as a link entry (the path plus the target string, or a "reparse point, not captured" marker). Restore/undo then does not silently lose a link the agent deleted. The walker never reads through it. A debug-level trace is fine; a per-link user warning is not wanted.
- **D-12:** **`calculate_dir_size` returns a counted-unreadable result.**
  - It returns the size plus a count of unreadable entries, does not follow links (cycle-safe), and no longer uses `filter_map(|e| e.ok())`.
  - Size-based retention (`audit cleanup`, including #1819's `--max-total-size`) treats a non-zero unreadable count as "size unknown". It never deletes on an under-count, and it reports the count to the user.
  - One locked file must not block all cleanup with a hard error.
- **D-13:** **#1536 (symlinked parent `extends`) is ADAPTED to the same rule.** Resolving a profile's `extends` parent handles Windows junctions and reparse points as well as symlinks. It must never resolve outside the allowed profile roots.

#### Globs and Windows variable form (INTEG-06: #1692, #1749)
- **D-14:** **#1692: absorb the env-var half only.**
  - Absorb multi-wildcard glob patterns for env-var allow/deny lists.
  - The hostname half is recorded as SKIP (or ADAPT-declined), with the reason: the Phase 122 grammar (D-03) stands, so mid-label or multi-wildcard hostname globs stay a fatal error.
  - The env-var glob syntax must still treat a malformed pattern as fatal (D-02).
- **D-15:** **#1749: `$WORKDIR` / `$HOME` on every platform.**
  - Session-hook script paths use one portable syntax.
  - On Windows, `$HOME` resolves to the fork's validated user-profile directory. It is never trusted raw from the environment (CLAUDE.md: validate env vars).
  - `%VAR%` is NOT expanded. It stays literal, so the path fails to resolve, which is fail closed.
  - Record this as the INTEG-06 "Windows variable-form decision".

#### Remaining INTEG-06 PRs
- **D-16:** The remaining PRs default to **ABSORB after a confirming symbol-level read**: #1533, #1571, #1607, #1931, #1804, #1819, #1508, #1917, #1702, #1703, #1801.
  - This is the same rule as Phase 122 D-18.
  - A disposition can change on evidence.
  - A per-PR table records each one with symbol-level confidence ("the files exist" is not "the symbols exist").
- **D-17:** **#1917 extends the existing scrub policy** (`crates/nono/src/scrub.rs`, `ScrubPolicyDiff` in `crates/nono/src/audit.rs`). It does not add a parallel `RedactionConfig`.

### Claude's Discretion
- **INTEG-05 golden vectors:** the fixture location (likely `crates/nono/tests/fixtures/` next to the `sigstore_golden` fixtures, or an in-module test), the serialization format, and how vectors are regenerated. Hard requirements:
  - every `AuditEventPayload` variant, fork-added ones included, has a vector;
  - adding a variant without a vector fails a test (for example, an exhaustive match or a variant count);
  - a perturbation proof shows that a shape change goes red.
- How the plans are split and in what waves, within the D-01 rules.
- The exact error wording, provided it names the entry or pack and the rule that failed.

### Deferred Ideas (OUT OF SCOPE)
- Glob patterns in hostname allow/deny lists (#1692 hostname half): declined. A future change would need to reopen the Phase 122 grammar deliberately, as its own phase.
- `%VAR%` expansion in Windows session-hook paths: declined for portability. Revisit only on user demand.
</user_constraints>

<phase_requirements>
## Phase Requirements

| ID | Description | Research Support |
|----|-------------|------------------|
| INTEG-01 | `nono pull ../..` and every traversal form rejected; install dir proven inside the store | Section "INTEG-01"; the validate-only-in-`parse_package_ref` approach is insufficient (callers bypass it); lexical `starts_with` alone does not catch `..` |
| INTEG-02 | `calculate_dir_size` returns counted-unreadable result, link-cycle safe | Section "INTEG-02"; two duplicated implementations; retention-site class list |
| INTEG-03 | Snapshot walker never leaves tracked root via symlink/junction/reparse point | Section "INTEG-03"; empirical walkdir/std Windows classification; full read-through site list |
| INTEG-04 | Audit record before the audited action; failed ledger append yields distinct non-zero finalization exit code | Section "INTEG-04"; fork has NO global-ledger writer in the CLI; Windows emit is warn-and-continue today; Unix supervisor records no capability decisions at all |
| INTEG-05 | Golden vectors fail on any `AuditEventPayload` shape change incl. fork-added variants | Section "INTEG-05"; upstream vectors cannot be copied (fork wire shape differs) |
| INTEG-06 | Remaining 14 PRs dispositioned | Section "INTEG-06 Disposition Table" |
</phase_requirements>

## Summary

The phase is mostly "adapt, not copy". Almost every upstream hunk assumes a fork shape that does not exist. The fork has **no `audit_ledger.rs` and no CLI caller of `append_session_to_ledger_file`** (the orphan was deleted in Phase 41-02), **no `record_capability_audit` on the Unix supervisor** (the symbol never existed in the fork's history), **no `load_profile_with_extends`/`prepend_cli_extends`** (#1686 deferred), **no `parse_file_backed_profile`**, **no `terminal_prompt::consent_prompt_available`**, **no `X-Nono-UUID` header**, and a **different `cmd_promote`**. Every dispositon below was made at symbol level for that reason.

Three findings change the plan shape. (1) Validating only inside `parse_package_ref` (what a literal reading of #1896 suggests) misses `run_update` (builds `PackageRef` by struct literal from lockfile keys) and four callers that `splitn('/')` raw strings straight into `package_install_dir`; the choke point must be `package_install_dir` itself, with a separate containment-only variant for removal (D-06). (2) The upstream containment check (`dir.starts_with(&store)`) is lexical and **passes `store/../..`**; the proof must be structural (remainder is exactly two `Component::Normal`) plus a canonical-root comparison. (3) On Windows, `walkdir` 2.5.0 + std (rustc 1.98.1) **do** classify symlinks and junctions as `is_symlink() == true` and do not descend them, but (a) `walkdir` **follows a junction/symlink given as the walk ROOT** (`follow_root_links` defaults to true), (b) non-symlink reparse points (cloud placeholders, dedup) report `is_symlink() == false` and ARE descended/read, and (c) five read-through sites exist outside the `is_file()` tests.

**Primary recommendation:** Build one reparse-aware helper in the core `nono::undo` module (`is_link_or_reparse(&Metadata)` using `file_type().is_symlink()` OR `FILE_ATTRIBUTE_REPARSE_POINT` on Windows), drive all four snapshot walks and the three CLI preflight/dir-size walks from it, put pack validation+containment in `package_install_dir` with a lenient removal variant, treat finalization failure as `Err`-from-`finalize_supervised_exit` mapped through a pure `exit_code_after_finalization_failure` with code **74**, and write the INTEG-05 vectors fresh against the fork's own wire shapes with an exhaustive-match variant guard.

## Architectural Responsibility Map

| Capability | Primary Tier | Secondary Tier | Rationale |
|------------|-------------|----------------|-----------|
| Pack name grammar + install-dir containment | CLI (`nono-cli/package.rs`) | — | Policy (what a pack name is) is CLI-owned per Library/CLI boundary |
| Dir-size counted-unreadable + retention decisions | CLI (`state_paths.rs`, `audit_commands`, `rollback_runtime`) | — | Retention policy is CLI UX/policy |
| Snapshot walk reparse/link handling, link manifest entries | Core library (`nono::undo`) | CLI (`rollback_preflight.rs` mirrors the rule) | The walker is a library primitive; preflight is a CLI estimator that must agree with it |
| Audit-before-act ordering (Windows supervisor) | CLI (`exec_strategy_windows/supervisor.rs`) | Core (`AuditRecorder` strict append) | Approval brokering is CLI supervisor; recorder is core |
| Finalization exit code + stderr line | CLI (`supervised_runtime`/`exec_strategy*`, `output.rs`) | — | ADR-86: "CLI owns the exit-code and UX wiring" |
| `AuditEventPayload` golden vectors | Core (`nono/src/audit.rs` tests + fixture) | — | Wire shape lives in core |
| Env-var glob matcher | Core (`nono::env_glob`, from #1917) | CLI (allow/deny, CLI flag parser, profile validation) | Shared by scrub (core) and env filters (CLI) |
| Profile `extends` source resolution, `env_credentials` merge, keyring URI validation | CLI (`profile/mod.rs`) | — | Profile loading is CLI |
| Session-hook `$VAR` expansion | CLI (`hook_runtime*.rs`, `profile::expand_vars`) | — | CLI |

## Standard Stack

### Core
| Library | Version | Purpose | Why Standard |
|---------|---------|---------|--------------|
| `walkdir` | 2.5.0 (Cargo.lock; workspace dep `"2"`) | Tree walk in snapshot, preflight, dir-size | Already used; behaviour on Windows verified empirically below |
| std `fs::symlink_metadata`, `FileTypeExt`/`MetadataExt::file_attributes` | rustc 1.98.1 on host; MSRV 1.82 | Link / reparse detection without new deps | Repo precedent: `agent_daemon/launch.rs` WR-33 uses `file_attributes() & 0x400` |
| `serde` `#[serde(default)]` | existing | Back-compat for new `SnapshotManifest` link field | Old manifests on disk must still deserialize |

### Supporting
| Library | Version | Purpose | When to Use |
|---------|---------|---------|-------------|
| `tempfile` | existing | Test fixtures | All new tests |
| `cmd /C mklink /J` via `std::process::Command` | n/a | Create a junction in Windows tests (no privilege needed) | Windows junction tests; symlink tests use `std::os::windows::fs::symlink_*` and must FAIL (not skip) if fixture creation fails |

### Alternatives Considered
| Instead of | Could Use | Tradeoff |
|------------|-----------|----------|
| attribute-bit check | `junction` crate | New dependency for something std provides; rejected (no new packages in this phase) |
| `walkdir` `follow_root_links(false)` | explicit root `symlink_metadata` check | Prefer the explicit check: it lets the walker log/skip a link root deliberately (upstream does the same) |

**Installation:** none. This phase adds **no external packages**.

**Version verification:** `cargo 1.98.1`, `rustc 1.98.1`, `walkdir 2.5.0` read from `Cargo.lock` and `cargo --version` in this session. [VERIFIED: local toolchain / Cargo.lock]

## Package Legitimacy Audit

No external packages are recommended; no registry installs occur in this phase. slopcheck not applicable.

**Packages removed due to slopcheck [SLOP] verdict:** none
**Packages flagged as suspicious [SUS]:** none

## Architecture Patterns

### System Architecture Diagram

```
INTEG-01  nono pull/remove/update/profile-load
  user ref | lockfile key | profile "packs" entry | manifest
        |            |               |                 |
        v            v               v                 v
  parse_package_ref  (struct literal) (raw splitn)   (...)        <-- 3 of 4 bypass parse_package_ref
        \____________|_______________|_________________/
                               v
                   package_install_dir(ns, name)   <== ONE choke point
                     1 grammar (D-04)  2 structural: remainder == 2 x Component::Normal
                     3 canonical-store compare (store may be a junction)
                               |  Err -> NonoError::PackageInstall(names pack + rule)
                               v
                   install / load / update / profile resolve
   run_remove -> package_install_dir_for_removal (containment only; D-06)

INTEG-03  snapshot walk (4 sites in snapshot.rs + 2 in rollback_preflight.rs)
  tracked root --lstat--> link/reparse? --yes--> record LinkEntry, SKIP (never open)
        | no
        v
  WalkDir(follow_links=false, follow_root_links irrelevant: root already vetted)
        |  each entry: DirEntry::file_type() / metadata() (lstat-class, no follow)
        |    is_symlink() OR attrs&0x400 ? -> record LinkEntry, skip_current_dir()
        |    is_file()?  -> hash_and_store / file_state_from_metadata (read-through sites)
        v
  SnapshotManifest { files, links(default), merkle_root(files only) }

INTEG-04  Windows capability dispatcher (single site, all 6 HandleKinds)
  request -> pre-backend denies (replay/token/kind/mask) -> best-effort emit (no action taken)
          -> approval backend -> Approved?
               yes -> STRICT append (Result) --Err--> Denied{audit write failed} + stderr, NO broker
                      Ok -> broker_*_to_process --Err--> Denied/AfterPrompt compensating event
  session end: finalize_supervised_exit -> Err? -> child==0 ? 74 : child code ; stderr line either way
```

### Recommended Project Structure
```
crates/nono/src/undo/
├── snapshot.rs      # walk sites use one helper; LinkEntry capture
├── types.rs         # SnapshotManifest.links (#[serde(default)]), LinkEntry
└── link.rs (new)    # is_link_or_reparse(), read_link_entry() — cfg(windows)/unix inside
crates/nono-cli/src/
├── package.rs       # validate_package_component (D-04), package_install_dir (choke point), package_install_dir_for_removal
├── state_paths.rs   # calculate_dir_size -> DirSize { bytes, unreadable }   (replaces 2 copies)
└── output.rs        # print_session_finalization_failure (stderr line)
crates/nono/tests/fixtures/audit-golden/   # optional: one JSON per variant (or in-module vectors)
```

### Pattern 1: structural containment proof (INTEG-01)
**What:** prove `dir` = `store/<ns>/<name>` without touching the filesystem, then compare the canonical roots.
**When to use:** inside `package_install_dir` and its removal variant.
```rust
// Source: derived from std::path::Component docs; fork precedent package.rs
fn contained_install_dir(store: &Path, ns: &str, name: &str) -> Result<PathBuf> {
    let dir = store.join(ns).join(name);
    let rel = dir.strip_prefix(store).map_err(|_| escape_err(&dir))?;
    let mut comps = rel.components();
    let ok = matches!(comps.next(), Some(Component::Normal(_)))
        && matches!(comps.next(), Some(Component::Normal(_)))
        && comps.next().is_none();
    if !ok { return Err(escape_err(&dir)); }
    // store may itself be a junction/symlink: compare canonical roots
    let canon_store = nono::try_canonicalize(store);
    let canon_dir = nono::try_canonicalize(&dir);
    if !canon_dir.starts_with(&canon_store) { return Err(escape_err(&dir)); }
    Ok(dir)
}
```
`try_canonicalize` (core `path.rs:15`) canonicalizes the nearest existing ancestor, so it works before the store exists. Note `store.join(ns)` with an absolute `ns` (`C:\x`, `/x`) REPLACES the base: `strip_prefix` fails, which is the desired rejection.

### Pattern 2: reparse-aware type test (INTEG-03)
```rust
// Source: empirical (this session) + agent_daemon/launch.rs WR-33 precedent
pub fn is_link_or_reparse(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() { return true; }
    #[cfg(windows)]
    { use std::os::windows::fs::MetadataExt; return meta.file_attributes() & 0x400 != 0; }
    #[cfg(not(windows))]
    { false }
}
```
Use `DirEntry::metadata()` (walkdir: lstat-class when `follow_links(false)`), never `Path::is_file()`.

### Pattern 3: counted-unreadable dir size (INTEG-02)
```rust
pub(crate) struct DirSize { pub bytes: u64, pub unreadable: u64 }
// iterate WalkDir::new(dir).follow_links(false); Err(e) -> unreadable += 1 (debug! the path);
// entry.file_type().is_file() (NOT is_symlink, NOT reparse) -> entry.metadata() Err -> unreadable += 1
// reparse-point dirs: skip_current_dir(), count nothing (do not follow)
```

### Anti-Patterns to Avoid
- **`dir.starts_with(&store)` as the only containment test:** lexical; `store/../..` passes it. Use the structural proof.
- **Validating only in `parse_package_ref`:** `run_update` (package_cmd.rs, `PackageRef { namespace, name, version: None }`), `policy.rs:~1488`, `command_runtime.rs:~152`, `profile_runtime.rs:~134` call `package_install_dir` with raw strings.
- **`path.is_file()` / `path.is_dir()` after `follow_links(false)`:** these follow links; `DirEntry::file_type()` does not.
- **Copying upstream golden vectors:** the fork's `AuditEntry.request` is a `CapabilityRequest` struct and `CapabilityDecision` carries `reject_stage`; the upstream JSON differs.
- **Using upstream's `FINALIZATION_FAILURE_EXIT_CODE = 1`:** collides with nono's own error exit (1) and with common child codes; D-08 requires distinct.
- **Treating "unreadable > 0" as zero:** size-based deletion on an under-count.

## Don't Hand-Roll

| Problem | Don't Build | Use Instead | Why |
|---------|-------------|-------------|-----|
| Windows junction creation in tests | custom FFI `DeviceIoControl` | `cmd /C mklink /J` | No privilege, verified working on this host |
| Reparse detection | a second private copy per file | one `nono::undo` helper | Class coverage: 4 snapshot walks + 2 preflight walks + dir-size must agree |
| Env-var glob | per-site matcher | `nono::env_glob::env_var_glob_matches` (#1917) | Env allow/deny and scrub redaction must not drift |
| Path normalisation for containment | string `replace("..")` | `Component` matching | CLAUDE.md "Path Security" |
| Windows home dir | raw `HOME`/`USERPROFILE` | `dirs::home_dir()` via `config::nono_home_dir()` (registry-backed `SHGetKnownFolderPath`) | See D-15 finding |

**Key insight:** each of these problems has a deceptively "obvious" one-site fix that leaves sibling sites open (the project's own recurring lesson). Plan by class, enumerate the sites, and test each site.

## Researcher Answers to CONTEXT Questions

1. **D-10: every type test in the walk.** `crates/nono/src/undo/snapshot.rs` has **four** `WalkDir` sites, not three: `collect_atomic_temp_files` (:397), `walk_and_store` (:765), `walk_current` (:837) and the `cleanup_new_atomic_temp_files` path (which reuses `collect_atomic_temp_files`). Type tests/read-throughs to convert: `tracked.is_file()` at :390, :733, :825 (root test; follows); `path.is_file()` at :413, :774, :846; `tracked.exists()` at each loop head (follows; a dangling link root is skipped by luck); `fs::metadata(path)`/`fs::metadata(tracked)` size pre-checks (follow); `hash_and_store_file` -> `ObjectStore::store_file` -> `fs::File::open(path)` (`object_store.rs:50`, follows) and `clone_or_write_object`; `file_state_from_metadata` (`snapshot.rs:982`, `fs::read` + `fs::metadata`, follow). CLI mirrors: `rollback_preflight.rs` :112 and :228 (`WalkDir`), `entry.path().is_file()`, `path.is_dir()`, `tracked.is_file()`. [VERIFIED: grep]
2. **D-10: walkdir/std classification on Windows.** Run on this host (rustc 1.98.1, walkdir 2.5.0, `mklink /J`, `/D`, file symlink, hard link): junction -> `walkdir DirEntry::file_type().is_symlink() == true`, `is_dir() == false` (NOT descended), std `FileType::is_symlink() == true`, attrs `0x410`; file symlink -> `is_symlink true`, attrs `0x420`/`0x410`; hard link -> ordinary file (attrs `0x20`, not a reparse point; counts as a regular file). **But** `Path::is_dir()` on the junction is `true` (it follows). **And a junction passed as the walk root IS followed** (`follow_root_links` defaults true): walking `t\junc` yielded `outside\o.txt` contents. Non-symlink reparse tags (OneDrive/cloud, dedup, WSL) cannot be fabricated here; std documents only symlink/mount-point tags as `is_symlink`, so they must be caught via `file_attributes() & 0x400`. [VERIFIED: empirical run, scratch program in the session scratchpad] The cloud/dedup tag behaviour is [ASSUMED] (not testable on this host); the plan should test the attribute branch with a unit test over a stubbed attribute value, not a real placeholder.
3. **D-08: numeric value.** Recommend **74** (sysexits `EX_IOERR`: "an error occurred while doing I/O"). Rationale from a full grep: nono's own exits are 0/1/2 (`main.rs`:246/251, clap=2); child-exec failure 126 (`exec_strategy.rs`, many `_exit(126)`); signals 128+N (up to 192); other fork binaries use 1/2/3/4/42 (`nono-wfp-service`, `windows-net-probe`); Windows timeout `0x102`=258; NTSTATUS-style values are negative/large `i32` and cannot equal 74; Unix truncates to 0..255. 74 sits outside every used set. A child that itself exits 74 is indistinguishable, which is why D-09 only substitutes when the child exited 0. [ASSUMED: sysexits value is convention, not verified against any consumer; operator may pick another value in 64..125]. Upstream's value is `1` (verified in the #1596 diff) and must NOT be copied.
4. **#1596 in the fork.** `FinalizeOutcome`/`record_session_in_ledger`/`AuditLedgerCorrupt` have no host: there is no CLI global-ledger append (verified: no `audit_ledger.rs`; `append_session_to_ledger_file` has only test callers; git history shows `e350df23`/`f1eeaa67` deleted the orphan). The fork's "ledger" that can fail at session end is the per-session `audit-events.ndjson` (`AuditRecorder`) plus the metadata/attestation writes inside `finalize_supervised_exit` (`rollback_runtime.rs:562`), all `?`-propagated today: a failure currently bubbles to `main` -> exit 1 and the child's code is lost. So INTEG-04's exit-code half is **ADAPT**: wrap the two `finalize_supervised_exit` call sites (`exec_strategy.rs:2138` Unix, `exec_strategy_windows/mod.rs:1226`) so `Err` becomes `Ok(reported_code)`. Do not invent a global ledger. `AuditLedgerCorrupt` is not needed; the C-FFI `map_error` hunk is therefore not needed either.

## INTEG-01 Detail (pack containment, #1896)

- Symbol evidence: fork `validate_package_component` (package.rs:302) is char-set only; `.`/`..` pass it (`"."` and `".."` are all-chars-allowed) and **empty** passes `all()` vacuously. `package_install_dir` (package.rs:323) has no check. [VERIFIED: read]
- Bypass inventory (class coverage): `parse_package_ref` is called at package_cmd.rs:21, 68, 315, 507, 536 and profile/mod.rs:3108/3135; but `package_install_dir` is also reached from raw splits at `policy.rs:~1488`, `command_runtime.rs:~152`, `profile_runtime.rs:~134`, `package_cmd.rs:run_update` (struct literal from a lockfile key), and `package_store_dir().join(".staging").join(&package_ref.namespace)` (package_cmd.rs:892) plus `package::profile_link_path(&name)` (`profiles_dir().join("{name}.json")`, no validation) bypass it entirely. All must flow through the choke point or an equivalent checked helper.
- New collision reason for D-04's leading-dot rule: the install flow uses `store/.staging/<ns>`; a namespace named `.staging` would alias staging. Also `lockfile.json` lives at the store root (a namespace `lockfile.json` would collide with it); add `lockfile.json` handling only if the plan wants belt-and-braces (it passes D-04; low risk, optional).
- D-06 mechanics: `run_remove` uses `parse_package_ref` (strict) at line 68. A pack whose name is now invalid would be un-removable. Add a removal-specific parse + `package_install_dir_for_removal` that enforces ONLY the structural/containment proof (no `.`/`..`/separators/empty/absolute), not the Windows-name rules. Everything else (load, update, profile resolve, `unregister_package_hooks`) uses the strict path and errors naming pack and rule.
- Test inputs (from CONTEXT specifics): `../..`, `..\..`, `.`, `./.`, `nul`, `NUL.txt`, `foo.`, `foo `, `.hidden`, `a/b/c`, absolute `C:\x`, empty namespace/name, plus a store root that is itself a junction/symlink (Windows junction via `mklink /J`; Unix symlink).

## INTEG-02 Detail (dir size, #1862)

- Two private duplicates exist: `audit_session.rs:342` and `rollback_session.rs:239` (both `filter_map(|e| e.ok())`, and `.metadata().ok()`), plus callers at audit_session.rs:278, rollback_session.rs:135 (`total_storage_bytes`), :154. Upstream #1862 moved a hardened copy to `state_paths.rs` but only `warn!`s (still undercounts) and its tests are Unix-symlink only. The fork must go further (D-12): return `DirSize { bytes, unreadable }`.
- `SessionInfo.disk_size: u64` is consumed at audit_commands.rs:295/366 (JSON output), rollback_commands.rs:351/694/974/992/1043/1439/1491/1498 (tests build literals), rollback_runtime.rs:124/151/153. Add `disk_size_unreadable: u64` (or `disk_size: DirSize`); update every literal.
- **Size-based retention class (D-12), all sites:** (a) `rollback_runtime.rs` auto-prune: `total > max_storage_bytes` then loops deleting oldest while `current_total.saturating_sub(session.disk_size)`. An under-counted session size means the loop keeps deleting MORE sessions: this is deletion on an under-count. With `unreadable > 0` anywhere in the total or a candidate, skip size-based pruning and report the count (session-count pruning at the first branch is unaffected). (b) #1819 `--max-total-size` (new in the fork's `cmd_cleanup`, audit_commands.rs:52). (c) display-only sites (rollback_commands 974/1043) just print "(N unreadable)".
- #1819 fork shape differs: fork `cmd_cleanup` has `audit_sessions`/`to_remove` (no `removable`, no `reject_if_sandboxed`), `AuditCleanupArgs` (cli.rs:3623) has no `max_total_size`. Port `max_total_size_split_at` (pure, 4 upstream unit tests port verbatim) and add `--max-total-size`; when any candidate or kept session has `unreadable > 0`, refuse to delete by size and print the count.
- Windows cycle safety: `follow_links(false)` plus skipping reparse dirs; hard links are counted once per path (document; same as before).

## INTEG-03 Detail (snapshot walk, #1493)

- Upstream design (verified in diff): `WalkResult { files, symlinks: HashSet<PathBuf> }`, `SnapshotManifest.symlinks`, restore unlinks session-created links via `remove_file` after `validate_restore_target`, symlinked tracked root skipped. Fork adaptation required by D-10/D-11: (1) predicate is `is_link_or_reparse`, not `is_symlink()` alone; (2) record a `LinkEntry` (path + `target: Option<String>` from `read_link`, or `None` = "reparse point, not captured") instead of a bare path set; (3) manifest field `#[serde(default)]` so existing `snapshots/NNN.json` still load (4 construction sites: snapshot.rs:144,171,1616,1652; types.rs:722 test).
- Recommend NOT adding links to the Merkle root (`MerkleTree::from_manifest(&files)`), keeping existing roots stable; record the limitation in the doc comment ("commitment covers regular files only", as upstream states). [Open Question 3]
- Restore semantics: do not recreate links (Windows symlink creation needs `SeCreateSymbolicLink`; reparse placeholders cannot be recreated); DO unlink session-created links (upstream behaviour) and DO surface "link removed by session, not restored" in the diff so it is not silent (D-11). Exact `Change` representation is the planner's call (`ChangeType` has only Created/Modified/Deleted/PermissionsChanged).
- Also fix the same class in `rollback_preflight.rs` (:105-150 root and child tests; :228 `exceeds_file_threshold`) so heavy-dir estimates match what the snapshot will walk; upstream's three Unix tests port with `#[cfg(unix)]` plus Windows junction variants.
- TOCTOU: the type check and the later `File::open` are separate syscalls. Mitigation to plan (defense in depth, optional but cheap): on Unix open with `O_NOFOLLOW` in `store_file`/`file_state_from_metadata`; on Windows open with `FILE_FLAG_OPEN_REPARSE_POINT` and re-check attributes on the handle. At minimum document the residual window; restore already re-validates parents (`validate_restore_target`).
- Empty-pass hazard (project lesson): a test that builds a junction fixture and asserts "file count == N" passes vacuously if fixture creation silently failed. Assert the link exists (`symlink_metadata` + attribute bit) before asserting the walker's behaviour.

## INTEG-04 Detail (#2010, #1596, #1804)

- **#2010 symbol evidence:** `record_capability_audit` exists only upstream (introduced by upstream `4f9552ec`, not an ancestor of the fork; never present in fork history, `git log -S` empty). The fork's Unix `handle_supervisor_message` (exec_strategy.rs:3788) records **no** `CapabilityDecision`/`UrlOpen` ledger events at all. The only capability-decision recording site is Windows `handle_windows_supervisor_message` (`exec_strategy_windows/supervisor.rs:1952`), whose `emit_to_ledger` closure is deliberately warn-and-continue ("T-23-03 ... MUST NOT abort the supervisor"). D-07 reverses that for approved decisions.
- **Recommended adaptation:** (1) Windows: for the Approved branch only, append the decision with a *strict* (Result-returning) helper BEFORE any `broker_*`/`open_windows_supervisor_path` call (single site ~2140-2271 covers all six `HandleKind`s); on `Err`, flip to `Denied{reason: "audit record could not be written: ..."}`, skip brokering, send the denial, print a loud stderr/`tracing::error!` line. Denials (no action follows) and the five pre-backend deny sites keep best-effort emit. (2) The G-04 post-approval broker failure now needs a compensating append (`Denied`, `reject_stage: AfterPrompt`) because the ledger is append-only; this makes a flipped request produce **two** events (Approved then Denied/AfterPrompt). Existing tests that pin one event per request: `recorder_emits_one_capability_decision_per_dispatched_request`, `wr01_pipe_rejects_after_prompt_on_readwrite_default_profile`, `wr01_socket_privileged_port_rejects_after_prompt_empirical`, `dispatcher_flips_approved_to_denied_on_{event,mutex,pipe,socket,job_object}_broker_failure`, and the AUD-05 5-entry test (supervisor.rs ~5344). [Open Question 1] (3) Unix: no recording site exists; adding one is scope growth (feeds Phase 125). Recommend recording the Unix gap as an explicit follow-up in the disposition table (ADAPT-Windows-only) unless the operator wants the Unix recording added here. [Open Question 2]
- **Test module path trap:** on Windows the file is mounted as `exec_strategy::supervisor::capability_handler_tests::...` (not `exec_strategy_windows::`); the selector `exec_strategy_windows::supervisor::tests::recorder` ran **0 tests** in this session. Use `capability_handler_tests` (verified `--list` output).
- **#1596 adaptation (D-08/D-09):** add `const FINALIZATION_FAILURE_EXIT_CODE: i32 = 74;` and `const fn exit_code_after_finalization_failure(child: i32) -> i32 { if child == 0 { 74 } else { child } }` (shape taken from upstream; unit test table `(0->74, 1->1, 7->7, 137->137, -1073741819->itself)` including an NTSTATUS-style negative). At both call sites replace `finalize_supervised_exit(...)?;` with a `match` that prints `output::print_session_finalization_failure(&err, child, reported)` (new; wording from upstream, "session unrecorded" per D-08) and returns `Ok(reported)`; the hook/proxy-drop work after it (Unix: diagnostics, `after` hooks; both: `proxy_handle`) must still run, which is the reason upstream returns a value instead of propagating. Failure injection for a deterministic test: poison the recorder `Mutex` (finalize maps the poisoned lock to `Err`) or, in core, build `AuditRecorder` with a read-only `File` (private field; in-module test) so `write_all` fails on both OSes.
- **#1804 adaptation:** fork's `execute_supervised` (Unix, exec_strategy.rs:2303-2321) still `?`-propagates `offer_profile_save_for_child`. Absorb `preserve_child_exit_after_profile_save(result, child_exit)` + `output::print_profile_save_failure` (upstream names, verified) and the `LearnError` display rename ("Profile save error"). The `/dev/tty` read+write probe hunks (`profile_save_runtime::terminal_prompts_available`, `terminal_approval.rs`) need `crate::terminal_prompt::consent_prompt_available` which the fork lacks: SPLIT (absorb the exit-code half; defer the tty-probe half, noting it as Unix-prompt behaviour outside INTEG-04). The fork's offer struct has no `url_denials` field, so the hunk context differs (adapt, do not cherry-pick).

## INTEG-05 Detail (golden vectors, #1603)

- Variants in the fork (core `audit.rs:67`): `SessionStarted`, `SessionEnded`, `CapabilityDecision` (+ fork `reject_stage`), `UrlOpen`, `Network`, `SandboxRuntime`, `CommandPolicy`, `PolicyOverrideApplied` (fork-added) = **8**. Upstream's test covers 7 and omits `PolicyOverrideApplied`.
- Existing: `rust_compatibility_golden_vectors` (audit.rs:2079) pins session digest, ledger chain hash and inclusion proof, **not** per-variant payload JSON. Existing `policy_override_applied_serializes_with_type_tag` is a partial check.
- Recommended design: an in-module test `audit_event_payload_golden_vectors` with a `check(label, payload, expected_json, expected_leaf)` table (upstream shape; leaf = `hash_event(json.as_bytes())`), vectors generated by running the fork's own serializer once and pasted (never copied from upstream), AND:
  1. **Exhaustiveness guard:** a `fn payload_tag(p: &AuditEventPayload) -> &'static str` with an exhaustive `match` (no `_` arm) used by the test, so adding a variant fails to COMPILE until the guard and a vector are added (the repo's `NetworkAuditDenialCategory::ALL` + `assert_all_variants_covered` pattern, Phase 115).
  2. **Two vectors per variant:** a minimal one and a fully-populated one (every `Option` `Some`). Upstream's all-`None` vectors cannot detect a new `skip_serializing_if` field being added; populated vectors can. Nested types in play: `AuditEntry`/`CapabilityRequest` (`path` is `#[deprecated]` here, `allow(deprecated)`), `UrlOpenRequest`, `NetworkAuditEvent` (27+ optional fields), `SandboxRuntimeAuditEvent`, `CommandPolicyAuditEvent`, `ScrubPolicyDiff` (via `SessionStarted.redaction_policy`), `RejectStage` (kebab-case).
  3. **Round-trip:** `serde_json::from_str::<AuditEventPayload>(json)` then re-serialize equals the vector (catches asymmetric serde attributes).
- Perturbation targets: rename a serde field on `PolicyOverrideApplied`; change `RejectStage` rename; add a field without `skip_serializing_if` to `UrlOpen`; add a 9th variant without a vector (must be a compile error).
- Cross-repo note: upstream's vectors are "shared with nono-py". The fork's wire shape for `CapabilityDecision` differs; do not change `../nono-py` here, but record in the plan that a binding-side companion is out of scope.
- `.planning/` public note: describe only the fork's own shapes.

## INTEG-06 Disposition Table

Confidence = symbol-level re-read of the fork against the upstream diff (`gh pr diff -R nolabs-ai/nono`). Dispositions below are recommendations; D-16 allows evidence to change the default.

| PR | Recommended | Fork symbol evidence (what exists / is absent) | Notes |
|----|-------------|-------------------------------------------------|-------|
| #1896 | ABSORB (strengthen) | `validate_package_component`, `package_install_dir` present, unchecked; upstream's own check is lexical | D-04/D-05/D-06; INTEG-01 |
| #1862 | ADAPT (stronger) | two private `calculate_dir_size` (audit_session.rs, rollback_session.rs); `state_paths.rs` has `use nono::...`, no walkdir import yet | Upstream only warns; fork returns counted-unreadable (D-12) |
| #1493 | ADAPT | `WalkResult`/`manifest.symlinks`/`symlink_needs_cleanup` ABSENT; 4 `WalkDir` sites + read-throughs listed above | Reparse predicate + LinkEntry (D-10/D-11) |
| #1536 | ADAPT | `parse_file_backed_profile` ABSENT; `load_from_file(path)` has no `cli_extends`; `ResolvedBase`, `resolve_extends`, `load_base_profile_raw` present | See pitfall 7: D-13 is STRICTER than upstream |
| #1571 | ADAPT, depends on #1536 | user-profile branch returns `ResolvedBase::Global(parse_profile_file(..))` (clears context); `load_profile_with_extends` ABSENT so the upstream test cannot be ported as written | Same plan as #1536; rewrite test over `load_from_file`/`load_profile` |
| #1702 | ABSORB, depends on #1536 | `is_under_user_profile_draft_dir` ABSENT; `user_profile_draft_dir` present (profile/mod.rs:4182); drafts excluded as sibling context | Uses `Path::starts_with` on canonical paths (matches CLAUDE.md) |
| #1703 | **SKIP (evidence-based change from default ABSORB)** | `cmd_promote` (profile_cmd.rs:501) + `verify_base_hash(base,current,name)` present; the missing-`.base` hard error is the documented mitigation "T-36.5-01 (stale-draft replay attack)"; upstream relaxes it to "infer + warn" | Weakens a fork threat mitigation; upstream's `verify_or_infer_base_hash`/`profile_file_open_error` ABSENT. Operator confirmation needed [Open Question 4] |
| #1533 | ABSORB | `merge_profiles` env_credentials arm (profile/mod.rs:3965) is `extend` only; both upstream test names ABSENT | Two upstream tests port verbatim |
| #1607 | ADAPT (split) | `validate_oauth2_auth` (profile/mod.rs:~1340): when `client_assertion` is set it returns `Ok` WITHOUT rejecting a co-set `client_id`/`client_secret` (fail-open gap); `tests/schema_shape.rs` ABSENT; `nono-profile.schema.json` present | Absorb the mutual-exclusion check + 3 tests; absorb schema field additions only for fields the fork's Rust model has; replace upstream's 400-line test with a fork-scoped model<->schema parity test (run it to discover real drift, do not assume) |
| #1931 | ABSORB | `validate_credential_key` (profile/mod.rs:1113) has no `keyring://` branch; `nono::keystore::is_keyring_uri`/`validate_keyring_uri` present (keystore.rs:662/685); `env_var`-required list (~line 1263) lacks keyring | Fork's function also lacks `cmd://`/`bw://` branches the upstream context shows; adapt hunks, do not widen scope |
| #1819 | ADAPT | `AuditCleanupArgs` has no `max_total_size`; `cmd_cleanup` differs (see INTEG-02) | Gate on D-12 |
| #1508 | **ALREADY SAFE (no-op)** | `X-Nono-UUID`, `build_context_headers`, `read_installation_uuid` all ABSENT; fork's UUID is used only by `update_check.rs` for the update-check request | Premise does not exist. Optional: guard test that registry requests carry no `X-Nono-*` identifier; dedup of two opt-out predicates (`update_check`, `pack_update_hint::is_opted_out`) is optional cleanup |
| #1917 | ABSORB (extends scrub) | `ScrubPolicy.sensitive_env_vars`, `add_env_var`, `diff_from_secure_default`, `ScrubPolicyDiff.added_env_vars` present; `env_glob.rs`, `sensitive_env_var_patterns`, `add_env_var_pattern` ABSENT; `DiagnosticsConfig` present (profile/mod.rs:2354) with no `redaction` | Patterns reported inside `added_env_vars` (no new public field); `ScrubPolicyDiff` wire shape UNCHANGED, so INTEG-05 vectors are unaffected; touches 16 upstream files, trim to fork-existing ones (no `tool-sandbox/platform/*` in fork's `src/tool-sandbox`? verify at plan time) |
| #1692 | ABSORB env half only; hostname half SKIP | `matches_env_var_patterns` (env_sanitization.rs:~115) trailing-`*` only; `validate_env_var_patterns` (:~157), `parse_env_filter_pattern` (cli.rs:139), call sites exec_strategy.rs:593/602/811/818, windows/launch.rs:832/837, profile_runtime.rs:1188/1202; `net_filter.rs` hostname grammar is Phase 122 final | Upstream adds a `case_insensitive` parameter (Windows); keep it |
| #1749 | ADAPT | `profile::expand_vars` present (profile/mod.rs:4298); hook runtimes call `validate_hook_script(&hook.script)` / `validate_hook_script_windows(&hook.script)` with NO expansion (hook_runtime.rs:83/148, hook_runtime_windows.rs:100/167) | See pitfall 8 (D-15 home resolution) |
| #1801 | **ALREADY PRESENT** | all three `tracing_subscriber::fmt::layer()` paths already use `.with_writer(...)` stderr (cli_bootstrap.rs:439-460) | Record; add a one-line characterization test only if cheap |
| #1804 | ABSORB (split) | see INTEG-04 | tty-probe half DEFER |
| #2010 | ADAPT (Windows only) | see INTEG-04 | Unix recording gap = follow-up |
| #1596 | ADAPT | see INTEG-04 | no `audit_ledger.rs` |
| #1603 | ADAPT | see INTEG-05 | fresh vectors |

## Common Pitfalls

### Pitfall 1: lexical containment passes `..`
**What goes wrong:** `store.join("..").join("..").starts_with(store)` is true. **Why:** `Path::starts_with` compares components, and `..` is a component. **Avoid:** structural proof (two `Normal` components) plus canonical comparison. **Warning sign:** a test that only checks `rejects_dotdot_package_ref` passes via the grammar and never exercises the containment layer; add a test calling the containment helper directly with a pre-joined dir (perturbation: remove the grammar rejection, containment test must still be red->green).

### Pitfall 2: junction as walk root is followed
Verified. Check the root with `symlink_metadata` before `WalkDir::new`, or set `.follow_root_links(false)`.

### Pitfall 3: non-symlink reparse points
Cloud placeholders/dedup report `is_symlink() == false` and `is_dir()/is_file()` true; reading them can trigger hydration (network I/O, data pull). Gate on the attribute bit.

### Pitfall 4: walkdir `DirEntry::path().is_file()`
Follows links. Use `entry.file_type()` / `entry.metadata()`.

### Pitfall 5: wrong test selector passes with 0 tests
Verified this session: `exec_strategy_windows::supervisor::tests::recorder` -> "0 tests". Every command in the Validation section was `--list`-checked or is flagged "verify at plan time".

### Pitfall 6: guard audited for placement only
Per the project lesson: for each new guard, check placement (does it run before the action), predicate width (grammar rejects trailing dot AND space; reparse predicate covers non-symlink tags), and class coverage (all 4 snapshot walks, all pack paths, all 8 payload variants, all 6 handle kinds, all size-based retention sites).

### Pitfall 7: D-13 is stricter than #1536
Upstream canonicalizes the profile path and then resolves sibling `extends` from the CANONICAL parent directory, i.e. it deliberately follows a symlinked parent to its referent dir, which may be outside the profiles dir. D-13 says "never resolve outside the allowed profile roots". Reconcile as: canonicalize (Windows: `std::fs::canonicalize` resolves junctions and returns a `\\?\` path, so compare canonical-to-canonical) and then REQUIRE the canonical source to lie under an allowed root (user profiles dir, `.nono` project dir for sibling lookup, pack store, or the explicitly-passed `--profile` file's own directory), else a fatal `ProfileInheritance` error naming the profile and root. This INVERTS upstream's `test_transitive_extends_uses_symlinked_parent_referent` (referent outside the roots must now be rejected); keep an in-root-referent variant as the positive case. Allowed-roots definition is the planner's call; list them in the plan. An explicit `--profile path` has no "root" other than its parent; decide whether a link at that path is accepted (recommend: accept the explicit file, but resolve its siblings from the canonical directory only if that directory equals the lexical parent, else error).

### Pitfall 8: Windows `$HOME` is trusted raw today
`profile::expand_vars` takes `$HOME` from `config::validated_home()`, which on Windows prefers raw `HOME` (if absolute) then `USERPROFILE`/`HOMEDRIVE+HOMEPATH` (config/mod.rs:42-80); "validated" means only `is_absolute`. `config::nono_home_dir()` uses `dirs::home_dir()` (registry-backed `SHGetKnownFolderPath`, ignores env). D-15 therefore needs a hook-scoped home: add `expand_vars_with_home(path, workdir, home)` and have hook expansion pass `nono_home_dir()` on Windows (leave the general `expand_vars` behaviour alone so profile-path semantics do not change in this phase). `%VAR%` already stays literal (no code expands it), the post-expansion `validate_hook_script*` requires an absolute path, so a leftover `%X%` fails closed; add a test asserting exactly that. `$TMPDIR` uses `trim_end_matches('/')` which is wrong for Windows backslashes (cosmetic; note only).

### Pitfall 9: Windows env-var names are case-insensitive
Fork's current `matches_env_var_patterns` is case-sensitive; `deny_vars: ["GH_TOKEN"]` misses `gh_token` on Windows. Upstream #1692 adds `case_insensitive: bool`; pass `cfg!(windows)` at all 6 call sites (Unix stays exact: a case-insensitive ALLOW on Unix would widen). Pre-existing gap, closed by the absorb; add a Windows-case test.

### Pitfall 10: partial `.planning/` publication
`.planning/` is public. Describe fork behaviour only; the per-PR table cites upstream PR numbers as already in CONTEXT.

## Code Examples

### Exit-code mapping (shape from upstream #1596, value changed)
```rust
// Source: upstream PR #1596 supervised_runtime.rs (shape); value 74 is this fork's choice [ASSUMED]
const FINALIZATION_FAILURE_EXIT_CODE: i32 = 74;
#[must_use]
const fn exit_code_after_finalization_failure(child_exit_code: i32) -> i32 {
    if child_exit_code == 0 { FINALIZATION_FAILURE_EXIT_CODE } else { child_exit_code }
}
```

### Variant guard
```rust
// Source: fork pattern audit/diagnostic categories (Phase 115)
fn payload_tag(p: &AuditEventPayload) -> &'static str {
    match p {
        AuditEventPayload::SessionStarted { .. } => "session_started",
        AuditEventPayload::SessionEnded { .. } => "session_ended",
        AuditEventPayload::CapabilityDecision { .. } => "capability_decision",
        AuditEventPayload::UrlOpen { .. } => "url_open",
        AuditEventPayload::Network { .. } => "network",
        AuditEventPayload::SandboxRuntime { .. } => "sandbox_runtime",
        AuditEventPayload::CommandPolicy { .. } => "command_policy",
        AuditEventPayload::PolicyOverrideApplied { .. } => "policy_override_applied",
        // NO wildcard arm: a new variant must fail to compile here.
    }
}
```

### Junction fixture (Windows test)
```rust
// cmd /C mklink /J <link> <target>; assert the attribute bit before using it
let st = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&target).status()?;
assert!(st.success());
assert!(std::fs::symlink_metadata(&link)?.file_type().is_symlink()); // fixture really is a link
```

## State of the Art

| Old Approach | Current Approach | When Changed | Impact |
|--------------|------------------|--------------|--------|
| `is_symlink()` alone is "insufficient for junctions" (fork comment, agent_daemon/launch.rs WR-33) | On rustc 1.98.1 junctions report `is_symlink() == true` | std Windows `FileType::is_symlink` includes mount-point tag in modern std | Keep the attribute-bit check anyway for non-symlink reparse tags; do not rely on `is_symlink` alone |
| `follow_links(false)` believed to make a walk link-safe | Root links are still followed (walkdir 2.5.0 default) | n/a | Vet the root explicitly |

**Deprecated/outdated:** the fork comment claiming junctions evade `is_symlink()` is stale for current toolchains but harmless; do not "correct" it in this phase.

## Assumptions Log

| # | Claim | Section | Risk if Wrong |
|---|-------|---------|---------------|
| A1 | Exit code 74 (sysexits EX_IOERR) is acceptable as the finalization code | Researcher Answers #3 | Operator prefers another value; one-constant change plus docs |
| A2 | Cloud/dedup/WSL reparse tags report `is_symlink() == false` in std | INTEG-03, Pitfall 3 | If std did classify them, the attribute check is merely redundant (safe) |
| A3 | Not adding links to the Merkle root is acceptable | INTEG-03 | Verifiers might expect link tamper-evidence; adding later changes roots |
| A4 | Option A (two ledger events when a post-approval broker failure flips) is the right ordering model | INTEG-04 | Alternative of moving pipe/socket policy pre-checks ahead of the pre-act record keeps one event but is a larger refactor |
| A5 | Dispositions SKIP #1703 / ALREADY SAFE #1508 / ALREADY PRESENT #1801 | INTEG-06 table | Operator may want #1703 absorbed anyway |
| A6 | `dirs::home_dir()` is registry-backed on Windows (dirs crate behaviour, not re-read in this session) | Pitfall 8 | If it consults env, D-15 needs a direct `SHGetKnownFolderPath(FOLDERID_Profile)` call (the core crate already uses `SHGetKnownFolderPath` for ProgramData, sandbox/windows.rs:1260) |

## Open Questions (RESOLVED — see "Operator Resolutions" at end)

1. **Two events per flipped Windows capability request?**
   - Known: ledger is append-only; D-07 requires Approved be recorded before brokering; G-04 can flip to Denied after.
   - Unclear: whether consumers (`audit_commands::read_capability_decisions_from_ledger`, per-stage counters, AUD-05 tests) tolerate Approved+Denied for one request.
   - Recommendation: Option A (compensating Denied/AfterPrompt event); update the ~9 pinned tests; confirm with operator at plan review.
2. **Unix capability-decision recording gap.**
   - Known: fork's Unix supervisor writes no `CapabilityDecision`/`UrlOpen` ledger events, so #2010's ordering has nothing to reorder there.
   - Unclear: whether Phase 123 should add recording or only record the gap.
   - Recommendation: record as follow-up (feeds Phase 125 "audit ordering"); keep Phase 123 Windows-only for #2010.
3. **Links in the Merkle commitment.** Recommend no (A3); confirm.
4. **#1703 SKIP vs ABSORB.** Evidence-based recommendation is SKIP (relaxes T-36.5-01). Needs an operator yes/no because D-16's default was ABSORB.
5. **D-13 allowed-roots list and explicit `--profile <link>` handling** (Pitfall 7). Planner defines; operator confirms.
6. **`tool-sandbox/platform/{linux,macos}.rs` and other #1917 file hunks:** confirm which of the 16 upstream files have fork counterparts (fork `src/` listing shows no `tool-sandbox` directory at top level); trim at plan time.

## Environment Availability

| Dependency | Required By | Available | Version | Fallback |
|------------|------------|-----------|---------|----------|
| cargo / rustc | all | ✓ | 1.98.1 | — |
| `cross` + Docker daemon | linux-gnu cross clippy | ✓ (server responds) | cross 0.2.5, Docker 29.7.2 | document runner failure then PARTIAL->CI |
| `cargo-zigbuild` + `zig` | apple-darwin cross clippy | ✓ | 0.23.0 | same |
| `SDKROOT` | must be unset for zigbuild | ✓ (empty) | — | — |
| `gh` | upstream diff reads | ✓ | 2.91.0 | — |
| `python` | not needed | ✓ (3.12.10) | — | — |
| `make` | NOT installed | ✗ | — | use underlying cargo commands (below) |
| Windows symlink creation | symlink tests | ✓ here (mklink /D, file symlink succeeded) | — | tests must fail, not skip, if creation fails |

**Missing with no fallback:** none.

## Validation Architecture

### Test Framework
| Property | Value |
|----------|-------|
| Framework | Rust built-in `cargo test` (+ `proptest` available); integration tests under `crates/nono-cli/tests/` |
| Config file | none (workspace `Cargo.toml`) |
| Quick run command | `cargo test -p nono-sandbox-cli --bin nono <module>::tests` / `cargo test -p nono-sandbox --lib <module>::tests` |
| Full suite command | `cargo test --workspace --all-targets` (note the 36-binary CLI sweep can stall ~25 min; prefer module-scoped runs per task); `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`; `cargo fmt --all -- --check` |

Selectors verified with `--list` this session (>=1 test): `-p nono-sandbox --lib audit::tests` (15), `-p nono-sandbox --lib undo::snapshot::tests` (23), `-p nono-sandbox-cli --bin nono package::tests` (8), `rollback_runtime::tests` (6), `state_paths::tests` (3), `rollback_preflight::tests` (7), `capability_handler_tests` (Windows, via `recorder_emits_one`, `wr01`, `dispatcher_flips` filters). New test names below are PROPOSED; after writing, re-run `--list` with the exact filter and require >=1 and "ran N" > 0.

### Phase Requirements -> Test Map

| Req | Behavior | Proposed test(s) | RED on pre-change | Perturbation target | Command |
|-----|----------|------------------|-------------------|---------------------|---------|
| INTEG-01 | `../..`, `..\..`, `.`, `nul`, `NUL.txt`, `foo.`, `foo `, `.hidden`, empty rejected by grammar | `package::tests::rejects_traversal_and_windows_unsafe_components` (table) | yes (only char-set check today; `..`/empty/`nul` pass) | delete the `..` arm; delete the reserved-name arm | `cargo test -p nono-sandbox-cli --bin nono package::tests::rejects_` |
| INTEG-01 | Containment independent of grammar (pre-joined dir with `..`; absolute ns) | `package::tests::install_dir_containment_is_structural` | yes | replace structural check with `starts_with` only (must go red) | `... package::tests::install_dir_containment` |
| INTEG-01 | store root itself a junction/symlink | `package::tests::install_dir_inside_linked_store_root` (Windows junction; Unix symlink; assert link fixture real) | yes | drop canonical-root compare | `... package::tests::install_dir_inside_linked` |
| INTEG-01 | every path uses the choke point: update-from-lockfile-key, raw-split callers | `package_cmd::tests::update_rejects_traversal_lockfile_key`; `policy::tests` / `command_runtime` raw-split case | yes | re-introduce a raw `join` in one caller | `... package_cmd::tests::update_rejects` |
| INTEG-01 | D-06: invalid-name installed pack: load/update error naming pack+rule; remove succeeds | `package_cmd::tests::remove_invalid_named_pack_still_works`, `profile::tests::load_invalid_named_pack_fails_closed` | yes | make removal use strict path (must go red) | `... package_cmd::tests::remove_invalid` |
| INTEG-02 | unreadable entry counted, not dropped; no follow; cycle terminates | `state_paths::tests::dir_size_counts_unreadable` (inject via a directory with an unreadable child: Unix chmod 000; Windows: file opened with exclusive share lock held for the test, assert `unreadable>=1`, else fail not skip), `dir_size_does_not_follow_link_or_cycle` | yes (function returns bare `u64`) | restore `filter_map(ok)` | `cargo test -p nono-sandbox-cli --bin nono state_paths::tests::dir_size` |
| INTEG-02 | retention never deletes on unreadable>0 | `rollback_runtime::tests::auto_prune_skips_size_pruning_when_size_unknown`; `audit_commands::tests::max_total_size_refuses_on_unknown_size`; `max_total_size_split_at_*` (4 ported) | yes | ignore the unreadable count | `... rollback_runtime::tests::auto_prune`, `... audit_commands::tests::max_total_size` |
| INTEG-03 | file symlink inside tracked root: content not stored/hashed | `undo::snapshot::tests::walk_does_not_read_through_file_symlink` (Unix symlink; Windows file symlink, fixture asserted) | yes (`path.is_file()` follows) | revert one walk site to `path.is_file()` (run once per site: 4 sites) | `cargo test -p nono-sandbox --lib undo::snapshot::tests::walk_does_not_` |
| INTEG-03 | junction/dir link not descended AND junction as tracked root skipped | `..::junction_inside_root_not_traversed`, `..::junction_as_tracked_root_is_skipped` (Windows) | root case yes | drop root vet | same prefix |
| INTEG-03 | non-symlink reparse attr path | `..::reparse_attribute_without_symlink_tag_is_a_link` (unit over the helper with a stubbed attr value) | yes | drop attribute branch | same |
| INTEG-03 | link recorded (path + target / marker); manifest back-compat; restore unlinks session-created link, reports deleted link | `..::manifest_records_link_entry`, `..::old_manifest_without_links_deserializes`, `..::restore_unlinks_session_created_link` | yes | stop recording | same |
| INTEG-03 | preflight agrees with walker | `rollback_preflight::tests::heavy_dirs_ignores_linked_child`, `..::file_threshold_ignores_links` (+ Windows variants) | yes | revert `is_symlink` guard | `cargo test -p nono-sandbox-cli --bin nono rollback_preflight::tests` |
| INTEG-04 | finalize failure: child 0 -> 74; child 3 -> 3; stderr line | `supervised_runtime::tests::finalization_failure_downgrades_only_a_clean_exit` (pure) + `rollback_runtime::tests::poisoned_recorder_is_a_finalization_error` + integration `crates/nono-cli/tests/finalization_exit.rs` (child exits 0 / 3, injected failure) | yes (Err bubbles to exit 1) | change 74 to 1; always-override | `cargo test -p nono-sandbox-cli --bin nono supervised_runtime::tests::finalization` |
| INTEG-04 | #1804: profile-save failure preserves child code | `exec_strategy::tests::profile_save_failure_preserves_child_exit_code` (Unix cfg; cross-target clippy required) | yes | return Err again | via `cross`/CI (Unix-only) |
| INTEG-04 | #2010 Windows: audit append fails -> request denied, broker NOT called, child sees Denied | `exec_strategy::supervisor::capability_handler_tests::audit_write_failure_denies_before_brokering` (strict recorder with read-only file); plus update the pinned one-event tests | yes (today: warn-and-continue then brokers) | make emit non-strict | `cargo test -p nono-sandbox-cli --bin nono capability_handler_tests::audit_write_failure` |
| INTEG-04 | ordering: Approved event precedes broker call (sequence assertion) | `capability_handler_tests::approved_event_is_recorded_before_broker` | yes | move emit after broker | same |
| INTEG-05 | per-variant vectors (minimal + populated), round-trip | `audit::tests::audit_event_payload_golden_vectors` | n/a-new (RED check: run before vectors pasted, expect mismatch) | rename a `PolicyOverrideApplied` field; add field to `UrlOpen`; change `RejectStage` rename | `cargo test -p nono-sandbox --lib audit::tests::audit_event_payload_golden_vectors` |
| INTEG-05 | new variant without vector fails | exhaustive `payload_tag` match (compile-time) + `audit::tests::every_payload_variant_has_a_vector` (count of vectors == variant count constant) | compile error | add a 9th variant | `cargo test -p nono-sandbox --lib audit::tests::every_payload_variant` |
| INTEG-06 | #1533 | `profile::tests::env_credentials_child_overrides_base_by_destination_env_var` (+1) | yes | revert `retain` | `cargo test -p nono-sandbox-cli --bin nono profile::tests::env_credentials_child` |
| INTEG-06 | #1536/#1571/#1702 | `profile::tests::extends_junction_parent_*`, `..::extends_referent_outside_roots_is_fatal`, `..::draft_extends_*` | yes | drop canonicalize / drop roots check | `... profile::tests::extends_` |
| INTEG-06 | #1607 | `profile::tests::oauth2_client_assertion_and_client_id_mutually_exclusive` (+2); parity test | yes | remove exclusion | `... profile::tests::oauth2_client_assertion` |
| INTEG-06 | #1931 | `profile::tests::custom_credential_keyring_uri_*` (4) | yes | remove branch | `... profile::tests::custom_credential_keyring` |
| INTEG-06 | #1692 env half | `env_sanitization::tests::multi_wildcard_*`, case-insensitive Windows, malformed pattern fatal (`validate_env_var_patterns`, `parse_env_filter_pattern`) | yes (leading/infix `*` currently rejected) | revert to prefix-only | `... env_sanitization::tests::` |
| INTEG-06 | #1917 | `scrub::tests::scrub_policy_env_var_patterns_*` (4), `secure_default_has_no_env_var_patterns`; profile `diagnostics.redaction.extra_env_vars` load + audit `redaction_policy` carries patterns | yes | drop pattern match | `cargo test -p nono-sandbox --lib scrub::tests::` and `... profile::tests::redaction` |
| INTEG-06 | #1749 | `hook_runtime_windows::tests::hook_script_expands_workdir_and_home`, `..::percent_var_stays_literal_and_fails_closed`, `..::home_is_not_taken_from_env_home` (Windows) | yes | remove expansion; read raw env | `... hook_runtime_windows::tests::hook_script` |
| INTEG-06 | #1508/#1801/#1703/#1692-hostname/#1804-tty | disposition rows only (no code); optional characterization tests | n/a | n/a | n/a |

### Sampling Rate
- **Per task commit:** the module-scoped command for the files touched.
- **Per wave merge:** `cargo test -p nono-sandbox --lib` and `cargo test -p nono-sandbox-cli --bin nono` filtered to touched modules; `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`.
- **Cross-target (MUST, per CLAUDE.md):** any commit touching `exec_strategy.rs`, `snapshot.rs` cfg blocks, or `bindings/c`: `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` and `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset). Runbook: `.planning/templates/cross-target-verify-checklist.md`.
- **Phase gate:** `cargo test --workspace --all-targets` green (expect the documented baseline Windows failures in `nono_cli_windows_baseline_test_failures`; do not chase those) before `/gsd-verify-work`.
- **Perturbation protocol (D-01):** one perturbation at a time, sequential, nothing edits `crates/` while one runs, restore via `git checkout -- crates/` ONLY from a clean tree (commit first), record each in `123-PERTURBATION-EVIDENCE.md` (format of Phase 122).

### Wave 0 Gaps
- [ ] `crates/nono/src/undo/link.rs` (or equivalent) helper + unit tests
- [ ] Windows junction fixture helper shared by snapshot/preflight/package tests
- [ ] Read-only-file `AuditRecorder` test constructor (in-module, core) for strict-append failure injection
- [ ] `crates/nono-cli/tests/finalization_exit.rs` skeleton (integration; requires a failure-injection method that is not a production backdoor: prefer the in-process mutex-poison unit tests and keep the integration test to the exit-code mapping via a test-support child)
- [ ] `123-PERTURBATION-EVIDENCE.md`, `123-INTEG06-DISPOSITIONS.md` (reuse Phase 122 formats)

## Security Domain

### Applicable ASVS Categories
| ASVS Category | Applies | Standard Control |
|---------------|---------|-----------------|
| V2/V3 | no | n/a |
| V4 Access Control | yes | pack-store containment; snapshot tracked-root confinement; hook script path validation |
| V5 Input Validation | yes | `validate_package_component` grammar; env-glob grammar (fatal on malformed); keyring URI validator; profile `extends` roots |
| V6 Cryptography | no new use | existing SHA-256 audit hashing unchanged; do not hand-roll |
| V7 Error handling/logging | yes | audit-before-act; fail-closed denial; loud finalization failure line |
| V12 Files/resources | yes | no link traversal, TOCTOU residual noted |

### Known Threat Patterns
| Pattern | STRIDE | Standard Mitigation |
|---------|--------|---------------------|
| Pack name traversal (`../..`, device names) writing/removing outside the store | Tampering | grammar + structural containment + canonical-root compare |
| Agent plants a link in the tracked tree so the supervisor (outside the sandbox) copies an arbitrary file into the snapshot store, or restore writes through it | Information disclosure / Tampering | never read through links/reparse points; restore re-validates parents |
| Audit under-count making retention delete more than intended | Repudiation / DoS | counted-unreadable; no size-based delete when unknown |
| Approved action with no audit record | Repudiation | strict append before brokering; deny on failure |
| Child success masking an unrecorded session | Repudiation | distinct exit code 74 when child==0 |
| Symlinked/junctioned profile parent redirecting `extends` | Tampering / Elevation | canonicalize + allowed-roots (D-13) |
| Env var of different case bypassing deny list on Windows | Information disclosure | case-insensitive match on Windows |
| `HOME` env injection redirecting `$HOME/hook` | Elevation | known-folder home for hooks (D-15) |

## Sources

### Primary (HIGH confidence)
- Fork source read this session: `crates/nono-cli/src/package.rs`, `package_cmd.rs`, `audit_session.rs`, `rollback_session.rs`, `rollback_runtime.rs`, `rollback_preflight.rs`, `state_paths.rs`, `exec_strategy.rs`, `exec_strategy_windows/{mod,supervisor}.rs`, `profile/mod.rs`, `profile_cmd.rs`, `hook_runtime*.rs`, `cli_bootstrap.rs`, `config/mod.rs`, `exec_strategy/env_sanitization.rs`, `cli.rs`; `crates/nono/src/{audit,scrub,path}.rs`, `undo/{snapshot,types,object_store}.rs`
- Upstream PR diffs via `gh pr diff -R nolabs-ai/nono` for #1896, #1862, #1493, #1536, #2010, #1596, #1804, #1603, #1533, #1571, #1607, #1931, #1819, #1508, #1917, #1692, #1702, #1703, #1749, #1801 (all MERGED; dates from `gh pr view`)
- Empirical Windows run: scratch program using `walkdir 2.5.0` on rustc 1.98.1 over junction/dir symlink/file symlink/hard link
- `cargo test ... -- --list` selector verifications listed in Validation Architecture

### Secondary (MEDIUM confidence)
- `.planning/quick/261014-jtz-.../261014-jtz-UPST13-FEATURE-REVIEW.md` rows (symbol hints; several were refined or corrected here)
- `.planning/phases/122-network-filter-credential-route-hardening/122-NETH05-DISPOSITIONS.md` (table format)

### Tertiary (LOW confidence)
- Non-symlink reparse-tag behaviour in std (A2), `dirs::home_dir` registry-backed claim (A6), sysexits exit-code convention (A1)

## Metadata

**Confidence breakdown:**
- Standard stack: HIGH (no new packages; existing deps verified)
- Architecture: HIGH for fork-state findings; MEDIUM for the Windows ordering model (Open Question 1)
- Pitfalls: HIGH (most empirically or grep verified)
- Exit code value: MEDIUM-LOW (convention)

**Research date:** 2026-10-17
**Valid until:** 2026-11-16 (fork code moves per phase; re-grep symbols before planning if Phases 124/125 land first)

## Suggested Plan Split (Claude's Discretion, for the planner)

Respecting read-before-write and file-overlap hazards (`profile/mod.rs` and `nono-profile.schema.json` are touched by several items and must be serialized):

- **Wave 1 (disjoint files, parallel-safe):** P1 INTEG-01 (`package.rs`, `package_cmd.rs`, callers); P2 INTEG-02 + #1819 (`state_paths.rs`, `audit_session.rs`, `rollback_session.rs`, `rollback_runtime.rs` retention, `audit_commands.rs`, `cli.rs` flag); P3 INTEG-03 (`nono/src/undo/*`, `rollback_preflight.rs`); P5 INTEG-05 (`nono/src/audit.rs` tests only).
- **Wave 2:** P4 INTEG-04 (`supervised_runtime`/`exec_strategy.rs`/`exec_strategy_windows/*`/`output.rs`/`rollback_runtime.rs`) after P2 (shares `rollback_runtime.rs`); P6 profile cluster #1536 -> #1571 -> #1702 -> #1533 -> #1607 -> #1931 (serial, one plan, `profile/mod.rs` + schema).
- **Wave 3:** P7 env-glob + scrub (#1692 env half, #1917; touches `profile/mod.rs`/schema after P6, `env_sanitization.rs`, `cli.rs`, `profile_runtime.rs`, `scrub.rs`, `lib.rs`); P8 #1749 hooks + disposition document + perturbation evidence close-out.

## Operator Resolutions (2026-10-17, plan-phase)

These resolve the Open Questions above. They are LOCKED for planning.

- **OQ-1 Flip events → TWO EVENTS.** On Windows, a strict ledger append of `Approved` happens before any `broker_*` call. If the broker fails after approval, a compensating `Denied`/AfterPrompt event is appended. Update the ~9 tests that pin one event per request.
- **OQ-2 #2010 scope → WINDOWS NOW, UNIX → PHASE 125.** Reorder the Windows dispatcher only. The Unix supervisor's missing capability-decision recording is recorded as an explicit Phase 125 follow-up (not built here).
- **OQ-3 Links in Merkle root → planner discretion; default per research recommendation** (links recorded as link entries, kept out of the content Merkle root unless research says otherwise).
- **OQ-4 #1703 → SKIP.** The fork keeps the T-36.5-01 stale-draft mitigation; the INTEG-06 table records SKIP with that rationale.
- **OQ-5 D-13 allowed roots → PROFILE DIRS + EXPLICIT FILE.** Allowed roots: the user profile dir, the pack store and the built-ins. An explicit `--profile <path>` is canonicalized and accepted as the operator's own choice. The target of an `extends` must canonicalize under an allowed root, or under the extending profile's own canonical directory. Otherwise it is a fatal error that names the entry.
- **OQ-6 #1917 file list → trim to the files the fork actually has** (no top-level `src/tool-sandbox`).
- **Exit code → 74** (`FINALIZATION_FAILURE_EXIT_CODE`) unless the planner finds a collision; it is documented, with the D-09 precedence rule.
