# Phase 126: Path-Semantics Adaptations - Research

**Researched:** 2026-10-20
**Domain:** Windows path semantics for profile `filesystem.deny` / grants; launch-surface fidelity (argv, cwd/PWD, links); cross-platform deny-within-allow assertion
**Confidence:** HIGH on code reads (symbol-level, host-verified experiments); MEDIUM on NTFS/OS behaviour not re-measured live; LOW only where tagged `[ASSUMED]`

<user_constraints>
## User Constraints (from CONTEXT.md)

### Locked Decisions
(Copied from 126-CONTEXT.md `<decisions>`. Not re-litigated here. Section "Refutations" lists where a code read contradicts a decision's premise.)

- **D-00** Phase 125 D-01 process rules apply unchanged: every new test is RED on the pre-change fork and gets a perturbation proof (sequential, no `crates/` edits while one runs); cfg-gated Unix code gets cross-target clippy (`cross` for linux-gnu, `cargo-zigbuild` for darwin, `SDKROOT` unset); every test selector runs >=1 test (packages `nono-sandbox`, `nono-sandbox-proxy`, `nono-sandbox-cli --bin nono`); Windows `--bin nono` baseline is 9 known failures; never run gsd-sdk STATE/ROADMAP writers; `make` is absent; write in binary mode (CRLF breaks `include_str!` scans); `.planning/` text describes fork behaviour only. Disposition vocabulary ABSORB / ADAPTED / ALREADY PRESENT / ALREADY SAFE / SKIP / DEFER, each backed by a symbol-level read. Plan by CLASS with a test asserting the rule is identical across mirror sites. 125 D-21 handed the `deny_paths` / `matching_deny_path` refinement to this phase; build on that model, no parallel one.
- **D-01** Deny-within-allow REFUSES TO START on Windows, same as Linux. `validate_deny_overlaps` (or successor) runs on Windows; abort with the conflict list when a deny path (literal or glob-derived, D-10) falls under an allowed directory. Resolution: narrow the allow or lift the deny with `apply_deny_overrides` / `bypass_protection`. No deny ACEs on user data; no new per-file read claim (ADR-65 and Phase 119 wording stay true); macOS unchanged; error text must be Windows-accurate.
- **D-02** Built-ins get their DATA fixed, not exemptions. Enumerate every built-in profile x policy group as resolved on Windows; any combination that trips D-01 gets its allow narrowed or deny moved in `crates/nono-cli/data/policy.json`. Extend `test_all_groups_no_deny_within_allow_overlap` (or add a sibling) to assert no Windows-resolved built-in has deny-within-allow.
- **D-03** One shared check covers every Windows launch path (direct `nono run`, supervised, `nono agent launch` daemon, tool-sandbox hook wrapping), sits where caps are finalized, and a structural test asserts every launch path routes through it. `PreparedCaps::deny_paths` re-validation is the precedent.
- **D-04** Researcher item, no decision: per Windows token arm, is a read-deny OUTSIDE every allow enforced? Do NOT expand claims. Over-claim in Phase 119 / ADR-119 docs = FINDING for the operator, not fixed here.
- **D-05** Explicit file grant inside a denied path refuses to start unless the deny is explicitly overridden. Overlap check stops skipping file caps (`if cap.is_file { continue; }`). Upstream `EffectiveDenyPolicy` / `AppliedBypass` "grant wins, recorded" NOT adopted. #2019: ADAPTED, divergence recorded.
- **D-06** Spike answers yes/no for Linux, macOS, Windows. Check is in shared `policy.rs`. Linux via `cross test`; macOS by Seatbelt precedence reasoning plus zigbuild compile check (expected "no"); fix wherever "yes". Result recorded as a short artifact.
- **D-07** RED test and fix both land in 126 (same plan, D-00 RED/perturbation/green). No `#[ignore]`d failing test carried into 0.81.0.
- **D-08** Comparison basis on Windows: canonicalize BOTH deny and allow sides through the fork's existing canonicalizer (final path: expands 8.3, resolves junctions/symlinks, strips `\\?\`); for a non-existent tail canonicalize the longest existing ancestor and append the lexical remainder; compare by components, ignoring case; never a string prefix. One comparison helper at every deny-matching site.
- **D-09** Rejected at profile load (fail closed) on Windows: ADS (`:` outside the drive designator), drive-relative (`C:foo`), device/NT namespaces (`\\.\`, `\\?\GLOBALROOT`, `\??\`, ...); plain `\\?\C:\...` is stripped and accepted; literal 8.3 `~N` segments. Rejection names the pattern and the rule.
- **D-10** Expand glob matches at LAUNCH for the overlap check, plus a static subtree check: the glob's literal (non-wildcard) prefix is treated as a deny root; if any allowed directory contains that prefix, refuse.
- **D-11** Accepted by operator: on Windows (and Linux) a glob deny is a launch-time safety assertion, never an in-tree carve-out. Document in profile docs for Windows and Linux; error names the glob and the covering allow and suggests narrowing the allow.
- **D-12** UNC accepted in deny and allow; case-folded and compared on what redirector canonicalization returns, no 8.3/junction resolution assumed; if resolution fails, REFUSE rather than skip.
- **D-13** #1776 reparse chains ADAPTED: classify by name-surrogate bit; SYMLINK and MOUNT_POINT followed hop by hop up to upstream's `MAX_SYMLINK_HOPS`, every hop location deny-checked; non-name-surrogate tags (cloud, dedup, WOF) are plain files; any other name-surrogate tag (AppExecLink "included") fails closed; exceeding the cap fails closed. Build on `undo/link.rs`.
- **D-14** #1521 non-UTF-8 argv ADAPTED: lossless `OsString`/UTF-16 from clap to `CreateProcessW` and broker args, no `to_str()`/`to_string_lossy` on argv; test uses an unpaired-surrogate argument; audit/receipt/diagnostic output uses an escaped representation and never fails the launch.
- **D-15** #1564 PWD/cwd ADAPTED: if `PWD` is in the inherited env rewrite it to the workdir; strip hidden `=X:` per-drive cwd vars pointing at parent dirs, keep only the workdir drive's entry set to the workdir; native tools unaffected; apply on every Windows launch path.
- **D-16** #1807 permission-preserving copy ADAPTED: preserve read-only and hidden attributes only; new file takes the destination's inherited DACL; NEVER copy explicit source ACEs. Researcher first confirms what the fork's "write_file wiring" copy path is; if absent, decide on that evidence.

### Claude's Discretion
- How the shared comparison/canonicalization helper is factored (core primitive vs CLI) within ADR-86; policy stays in the CLI, a path-normalization primitive may live in core.
- The exact `MAX_SYMLINK_HOPS` value, matched to upstream unless a Windows reason to differ.
- Wording of error and refusal messages, provided D-11's content requirements are met.

### Deferred Ideas (OUT OF SCOPE)
- Enforcing deny-within-allow on the AppContainer arm with package-SID deny ACEs (would make a new per-path read claim needing ADR-65/119 re-ratification).
- Upstream #2019 `EffectiveDenyPolicy` / `AppliedBypass` "grant wins, recorded" model.
- Any fix for a D-04 over-claim in the boundary docs (goes to a follow-up and the operator).
- Reviewed todos not folded: `20261017-windows-redaction-policy-gap`, `20260816-ci-gates-outlived-their-scope`, `20260611-msi-vcredist-prereq`, `20260611-poc-cert-broker-clean-host`.
</user_constraints>

<phase_requirements>
## Phase Requirements

| ID | Description | Research Support |
|----|-------------|------------------|
| WPATH-01 | Glob patterns in filesystem fields behave correctly under Windows path rules; a glob deny cannot be evaded by case, 8.3, ADS, `\\?\`, drive-relative, or junction hops | The fork has NO glob support in any `filesystem` field today (F-5). Needs: pattern grammar + load-time rejections (D-09), launch expansion + literal-prefix root (D-10), the Windows-enabled overlap check (D-01/D-08), shared comparison helper. Upstream `expand_glob_deny_paths` is the reference (read via `gh api`). |
| WPATH-02 | Multi-hop links resolve as reparse chains; non-UTF-8 args are `OsString`; `PWD`/cwd correct on Windows | D-13 can be built on `std` (`is_symlink()` == name-surrogate, host-verified) with no new unsafe FFI; D-14 audit lists 9 lossy sites; D-15 has two env builders (one inherits NULL env); D-16 write_file copy path does not exist in the fork. |
| WPATH-03 | #2019 spike: does a file grant defeat `filesystem.deny` | YES on Linux and (once the gate is lifted) Windows; NO on macOS. Evidence and RED-test sketch below. |
</phase_requirements>

## Summary

CONTEXT's central precondition is **confirmed**: `policy::validate_deny_overlaps` returns `Ok(())` on every non-Linux target (`policy.rs:1355-1358`), and on Windows the only deny-side step in `finalize_caps` is `caps.remove_exact_file_caps_for_paths` (`capability_ext.rs:1289`), which drops only file caps whose `original`/`resolved` equals a deny path exactly (`capability.rs:1441-1450`). No deny ACE protects user data (`deny_sid_on_path` non-test callers are the receipt sink at `receipt_sink.rs:526,529` and the broker sink at `nono-shell-broker/src/main.rs:758`). So a `filesystem.deny` under an allowed directory is unenforced and unreported on Windows today.

Three larger facts reshape the plan versus CONTEXT's framing. (1) **The fork has no glob support at all** (#1580 is ABSENT: no `expand_glob_deny_paths`, `add_glob_deny_rules`, `escape_glob_literal`). A `*` in a deny entry today is pushed into `deny_paths` as a literal path that matches nothing, on every platform, silently. WPATH-01 is therefore a net-new feature (grammar, load-time rejection, expansion, root check), not a Windows tweak of an existing one. (2) **There are four caps-finalization sites, not one**, and two of them skip the existing check: the `--config` manifest branch of `prepare_sandbox_with_context` drops `filesystem.deny` entirely (all platforms), and the daemon (`build_daemon_capability_set`) never resolves policy groups or deny paths. A typestate (`ValidatedCaps`) is the right way to make "every launch path routes through the check" a compile-time property. (3) **CONTEXT D-13 mis-states AppExecLink**: tag `0x8000001B` does NOT have the name-surrogate bit, so it is not a name-surrogate tag; see Refutations.

The built-in data is already clean: enumerating all 19 built-in profiles x Windows-applicable groups (groups with `platform` None or `windows`) finds **zero** literal deny-within-allow conflicts, so D-02 needs no `policy.json` data change, only the extended test (and a decision on directory-equality, F-6). The #2019 spike answer is **yes on Linux, no on macOS, yes on Windows once the gate lifts**; D-05's fix is a few lines in the shared check.

**Primary recommendation:** Build one core path primitive (cross-platform component compare with Windows verbatim-strip and case folding, plus a fail-closed link-hop collector), one CLI deny model (`DenyRule` = literal path or glob root) validated by one function that returns a `ValidatedCaps` typestate consumed by `LaunchPlan` and `launch_agent`, and treat the manifest branch and daemon as first-class callers. Sequence: path primitive -> deny model/grammar -> check + choke point (+ #2019) -> {data/test, launch fidelity} -> docs/artifacts.

## Architectural Responsibility Map

| Capability | Primary Tier | Secondary Tier | Rationale |
|------------|-------------|----------------|-----------|
| Path component compare, case folding, verbatim strip, link-hop collection | Core library (`crates/nono/src/path.rs`) | CLI callers | Pure path-normalization primitive, no policy (ADR-86 permits). Upstream put `collect_symlink_hops` in core `path.rs` too. |
| Glob grammar, load-time rejection, expansion, literal-prefix root | CLI (`profile/mod.rs`, `policy.rs`) | — | Policy and profile parsing live in the CLI. |
| Deny-within-allow assertion and refusal text | CLI (`policy.rs`) | — | Security policy; library stays policy-free. |
| "Every launch path routed through the check" | CLI (typestate in `capability_ext.rs`/`sandbox_prepare.rs`, consumed by `launch_runtime.rs`, `agent_daemon`) | — | Caps are finalized in the CLI for all launch paths. |
| argv as `OsString`/UTF-16; cwd/PWD env | CLI (`cli.rs`, `command_runtime.rs`, `execution_runtime.rs`, `exec_strategy_windows/launch.rs`, `agent_daemon`) | broker (`nono-shell-broker`) | Launch plumbing is CLI-owned. |
| Read-deny enforcement outside allows | OS (AppContainer arms only) | — | Not a nono policy tier; D-04 is a claim audit. |

## Standard Stack

### Core
| Library | Version | Purpose | Why Standard |
|---------|---------|---------|--------------|
| `globset` | 0.4.18 (workspace; already in `nono` and `nono-cli` `Cargo.toml`) | Glob compile/match for deny patterns | Already a dependency; upstream #1580 uses it. `[VERIFIED: Cargo.lock]` |
| `windows-sys` | 0.59 (already in both crates) | Optional: reparse tag read; `CompareStringOrdinal` | Already used; `Win32_Storage_FileSystem` + `Win32_System_SystemServices` already enabled in core. `[VERIFIED: crates/nono/Cargo.toml:85]` |
| `std::fs` / `std::path` | Rust 1.98.1 toolchain on host (MSRV 1.82) | `canonicalize`, `symlink_metadata`, `read_link`, `OsStrExt::encode_wide` | No new dependency needed for D-13/D-14. |

### Supporting
| Library | Version | Purpose | When to Use |
|---------|---------|---------|-------------|
| `tempfile` | workspace | Test fixtures | All new tests |
| `windows-sys` feature `Win32_Globalization` | 0.59 | `CompareStringOrdinal` (OS upcase table) | ONLY if the planner wants Unicode-exact folding (see Open Question 4); feature is NOT enabled in core today. |

### Alternatives Considered
| Instead of | Could Use | Tradeoff |
|------------|-----------|----------|
| `eq_ignore_ascii_case` (current helpers) | `CompareStringOrdinal(..., TRUE)` | ASCII-only fold misses non-ASCII case variants; matters only for UNC / unresolvable paths because D-08 canonicalization yields on-disk case for everything that exists. |
| Raw reparse-tag read (`GetFileInformationByHandleEx(FileAttributeTagInfo)`) | `std` `is_symlink()` + `read_link()` | `std` already treats exactly the name-surrogate set as symlinks and `read_link` only parses SYMLINK and MOUNT_POINT, so it yields D-13's classification with zero new `unsafe`. Raw read only needed to *distinguish which* surrogate tag in an error message. |
| Parallel `deny_globs` field | Replace `Vec<PathBuf>` with a `DenyRule` model | See Architecture Patterns / Open Question 2. |

**Installation:** none. No new crates. (If `Win32_Globalization` is chosen, it is a feature flag on an existing dependency.)

## Package Legitimacy Audit

No new external packages are recommended. `globset` and `windows-sys` are existing workspace dependencies already pinned in `Cargo.lock`.

| Package | Registry | Age | Downloads | Source Repo | slopcheck | Disposition |
|---------|----------|-----|-----------|-------------|-----------|-------------|
| globset 0.4.18 | crates.io | existing dep | existing | github.com/BurntSushi/ripgrep | not run (no new install) | Approved (already in tree) |
| windows-sys 0.59 | crates.io | existing dep | existing | github.com/microsoft/windows-rs | not run (no new install) | Approved (already in tree) |

**Packages removed due to slopcheck [SLOP] verdict:** none
**Packages flagged as suspicious [SUS]:** none

## Architecture Patterns

### System Architecture Diagram

```
profile JSON / policy.json groups / CLI flags
        |
        v
 [load-time pattern gate: D-09 rejections]   <-- profile/mod.rs finalize_profile (+ parse paths)
        |   (fail closed: names pattern + rule)
        v
 [expand tokens/vars -> absolute pattern] --> literal entry          --> DenyRule::Path
        |                                 \-> glob (`*`/`**` only)   --> expand at launch (walk literal-prefix root)
        |                                                              -> DenyRule::Glob{ pattern, root, matches }
        v
 [caps assembly]  from_args / from_profile / manifest branch / daemon build_daemon_capability_set
        |   (apply_deny_overrides, remove_exact_file_caps)
        v
 [CWD / workspace / pack grants added]  sandbox_prepare.rs
        |
        v
 [SINGLE CHOKE POINT]  enforce_deny_within_allow(deny_rules, caps) -> Result<ValidatedCaps>
        |   canonicalize both sides (nono::try_canonicalize) -> component compare, case-insensitive on Windows
        |   dir caps: deny under/equal-or-under allow dir;  file caps: file under deny (D-05);  glob root under allow dir (D-10)
        |   [link hops of each grant: every hop location deny-checked (D-13)]
        v
 LaunchPlan{ caps: ValidatedCaps }  ----------------------+---> execute_sandboxed (run / shell / wrap / supervised / hooks' nono run)
 launch_agent(caps: ValidatedCaps) -----------------------+---> nono-agentd AppContainer spawn
        |
        v
 [child env + argv finalize]  OsString/UTF-16 argv (D-14); PWD + =X: rewrite (D-15)  -> CreateProcessW / broker
```

### Recommended Project Structure
```
crates/nono/src/path.rs            # + paths_start_with/paths_eq (Windows-aware), collect_link_hops (fail-closed)
crates/nono/src/lib.rs             # re-export the above
crates/nono/src/sandbox/windows.rs # windows_paths_*_case_insensitive delegate to path.rs (no behaviour change)
crates/nono-cli/src/policy.rs      # DenyRule, glob expansion, enforce_deny_within_allow (renamed successor), error text
crates/nono-cli/src/profile/mod.rs # D-09 gate in finalize_profile (+ parse_profile_bytes/file)
crates/nono-cli/src/capability_ext.rs / sandbox_prepare.rs / launch_runtime.rs   # ValidatedCaps typestate; manifest branch routed
crates/nono-cli/src/agent_daemon/  # build_daemon_capability_set routed; launch_agent takes ValidatedCaps
```

### Pattern 1: Typestate choke point (compile-time "all paths route through")
**What:** `pub(crate) struct ValidatedCaps(CapabilitySet)` with a private constructor only reachable through `enforce_deny_within_allow`. `LaunchPlan.caps` and `launch_agent(caps)` take `ValidatedCaps`. A launch path that skips the check no longer compiles.
**When to use:** D-03. The house convention also wants a source-scan class test (see Validation Architecture) because typestate cannot prove the check ran with the *right* deny set; keep both, with a perturbation proof on the scan (CLAUDE-memory lesson: a discovery test must be perturbed or it is blind by construction).
**Example (sketch, not final code):**
```rust
// Source: this research; precedent: capability_ext.rs PreparedCaps::deny_paths re-validation (~2098-2153)
pub(crate) struct ValidatedCaps(CapabilitySet);
pub(crate) fn enforce_deny_within_allow(rules: &DenySet, caps: CapabilitySet) -> Result<ValidatedCaps> { /* ... */ }
```

### Pattern 2: Canonicalize both sides, then component compare
**What:** `nono::try_canonicalize` (`path.rs:15`, ancestor-walk fallback) on deny and allow; compare with a shared helper that on Windows strips `\\?\`/`\\?\UNC\` and folds case per component. Host-verified facts: `canonicalize` expands 8.3 (`C:\PROGRA~1` -> `\\?\C:\Program Files`) and normalizes case to on-disk (`c:\users\omack\NONO` -> `\\?\C:\Users\OMack\Nono`); `Path::starts_with` treats `\\?\C:\x` vs `C:\x` as different, is case-sensitive on components, and treats `b:stream` as ONE component so an ADS name never matches its base file lexically. `[VERIFIED: rustc experiments on this host, 2026-10-20]`

### Anti-Patterns to Avoid
- **Adding a parallel `deny_globs` model that `nono why`, sandbox_state, and the overlap check each read differently.** 125 D-21 says refine `deny_paths`, do not fork the model.
- **Pushing a glob's literal-prefix root into `deny_paths` as if it were a deny.** `matching_deny_path` (`why_runtime.rs:295`) would then report the whole prefix directory as denied. Keep the root in a distinct rule kind.
- **Asserting the check in a test by scanning one function by name** (P115 V-01 lesson). Enumerate all `LaunchPlan {` / `launch_agent(` construction sites and perturb.
- **Fixing the Windows gate with `cfg!(target_os = "windows")` branches inside the comparison.** Put the OS difference in the one shared helper only.

## Don't Hand-Roll

| Problem | Don't Build | Use Instead | Why |
|---------|-------------|-------------|-----|
| Final-path canonicalization (8.3, junctions, case, `\\?\`) | A bespoke path resolver | `std::fs::canonicalize` via `nono::try_canonicalize` | Host-verified to expand 8.3 and normalize case; already the fork's canonicalizer. |
| Glob compile/match | A hand-written matcher | `globset::GlobBuilder` with `.literal_separator(true)` (+ `.case_insensitive(true)` on Windows) | `*` must not cross separators; upstream does the same. `[CITED: docs.rs/globset GlobBuilder]` |
| Reparse classification | Raw tag tables | `symlink_metadata().file_type().is_symlink()` (name-surrogate) + `read_link()` | Verified: junction -> `is_symlink=true`; AppExecLink (`python.exe` under WindowsApps) -> `is_symlink=false` with reparse bit set. |
| argv quoting for UTF-16 | `String` round trips | `OsStrExt::encode_wide` and a wide-char port of `quote_windows_arg` | WTF-8/unpaired surrogates survive only in `OsString`/`u16`. |
| Windows case-insensitive path compare | A 4th copy | Promote ONE helper (see F-11) | Three copies exist today. |

**Key insight:** The sandbox cannot enforce read-deny inside an allow on Windows, so every protection here is a *launch-time refusal*. The only way a refusal leaks is a comparison that disagrees with what the OS considers the same path, so path-equivalence logic must exist exactly once.

## Runtime State Inventory

Not a rename/migration phase. Omitted per template. One related note: `sandbox_state.rs:148` serializes `deny_paths` to strings in the capability state file (`deny_paths: Vec<String>`); if the deny model changes shape the serde schema (`#[serde(default)]`, omitted when empty) must stay backward-compatible.

## Common Pitfalls

### Pitfall 1: Verbatim-prefix mismatch makes the check silently pass
**What goes wrong:** `cap.resolved` is `\\?\C:\...` (std canonicalize) but a raw deny path is `C:\Users\x/.ssh` (mixed separators from `expand_path`). `Path::starts_with` returns false. **Why:** `Prefix::VerbatimDisk` != `Prefix::Disk`. **Avoid:** compare only through the shared helper after canonicalization; test with a deny path in each spelling. **Warning sign:** check passes with a deny that clearly sits under an allow when the deny target does not exist.

### Pitfall 2: A "Windows enabled" check that is still blind to case
**What goes wrong:** lifting the `cfg!` gate alone does not catch `C:\USERS\X\.SSH` vs `c:\users\x`. Host-verified: `Path::starts_with` is case-sensitive on components (only the drive letter is normalized). **Avoid:** D-08 helper; RED test per evasion class (case, 8.3, ADS, `\\?\`, drive-relative, junction hop).

### Pitfall 3: `Path::starts_with` treats `name:stream` as a single component
**What goes wrong:** deny `...\secret.txt`, access `...\secret.txt:hidden` never matches lexically. **Avoid:** D-09 rejects `:` in patterns at load; the comparison helper should additionally refuse (not skip) candidate paths containing `:` past the drive designator.

### Pitfall 4: Vacuous structural tests
**What goes wrong:** the class test scans for the check by function name and passes while a new launch path bypasses it (P115 V-01, P117). **Avoid:** typestate plus a scan that enumerates ALL construction sites of `LaunchPlan`, `launch_agent`, and every `prepare_sandbox*` caller, with a perturbation step (temporarily remove a call, expect RED).

### Pitfall 5: Equality is not "under"
**What goes wrong:** the current check is `deny.starts_with(cap) && deny != cap.resolved` (`policy.rs:1368`): a directory grant EQUAL to a deny path is never flagged, yet the existing test comment (`policy.rs:2790-2792`) and the Landlock model say equality "silently disable[s] the deny". See F-6.

### Pitfall 6: `std::env::vars()` panics on non-Unicode environment
**What goes wrong:** `build_child_env` (`exec_strategy_windows/launch.rs:733`) iterates `std::env::vars()`. `[ASSUMED]` (std documents a panic for non-Unicode keys/values; not re-fetched in this session). Directly adjacent to D-14. **Avoid:** `vars_os()` with `OsString` pairs or skip-and-log.

### Pitfall 7: `Command`/PTY quirks when verifying
Windows supervised runs need a real console, and broker runs fail `GLE=87` under git-bash/MSYS (project memory): run any live UAT from PowerShell; unit tests are unaffected.

## Code Examples

### The existing check (what changes)
```rust
// Source: crates/nono-cli/src/policy.rs:1355-1377 (verified 2026-10-20)
pub fn validate_deny_overlaps(deny_paths: &[PathBuf], caps: &CapabilitySet) -> Result<()> {
    if !cfg!(target_os = "linux") { return Ok(()); }          // <-- D-01 lifts this for Windows
    for deny_path in deny_paths {
        for cap in caps.fs_capabilities() {
            if cap.is_file { continue; }                       // <-- D-05 removes this skip
            if deny_path.starts_with(&cap.resolved) && *deny_path != cap.resolved { /* conflict */ }
```

### #2019 RED test sketch (cross-platform, pure logic; runs on the Windows host and under `cross test`)
```rust
// Add in policy.rs tests. RED today: Linux (Windows after D-01) returns Ok for a file cap under a deny dir.
#[test]
fn file_grant_inside_denied_dir_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let denied = dir.path().join("secrets");
    std::fs::create_dir(&denied).expect("mkdir");
    let token = denied.join("token");
    std::fs::write(&token, "x").expect("write");
    let mut caps = CapabilitySet::new();
    let mut cap = FsCapability::new_file(&token, AccessMode::Read).expect("file cap");
    cap.source = CapabilitySource::User;
    caps.add_fs(cap);
    let deny = nono::try_canonicalize(&denied);
    let err = validate_deny_overlaps(&[deny], &caps).expect_err("file grant under deny must refuse");
    assert!(err.to_string().contains("secrets"));
    // lifting via apply_deny_overrides must make it pass (bypass_protection path)
}
```
Perturbation: restore `if cap.is_file { continue; }`; the test must go RED. Today the test is RED on Linux and, until the gate is lifted, on Windows (`Ok(())`). macOS: gated; do not claim a run.

### Link-hop collector (fail-closed adaptation of upstream)
```rust
// Source: upstream nolabs-ai/nono crates/nono/src/path.rs (MAX_SYMLINK_HOPS = 40, truncates on cap) -- adapted
// Fork differences: (a) exceeding the cap is an ERROR, (b) a reparse point that is_symlink() but whose read_link() fails is an ERROR,
// (c) non-name-surrogate reparse points are treated as plain files.
pub fn collect_link_hops(path: &Path) -> Result<Vec<PathBuf>> { /* walk components; symlink_metadata per prefix; is_symlink -> read_link */ }
```

## Findings On CONTEXT's Mandatory Confirmations

### 1. `validate_deny_overlaps` is a no-op off Linux: CONFIRMED
- `policy.rs:1355-1358` early return `if !cfg!(target_os = "linux")`. Doc comment (`:1339-1353`) says the same and names the missing backend wiring.
- Windows deny-side step in `finalize_caps` (`capability_ext.rs:1273-1313`): `apply_deny_overrides` x2 (profile, CLI) -> `caps.remove_exact_file_caps_for_paths(&resolved.deny_paths)` (:1289) -> `validate_deny_overlaps` (:1292, no-op) -> `find_denied_user_grants` only when `cfg!(target_os = "macos")` (:1299).
- Call sites of `validate_deny_overlaps`: `capability_ext.rs:1292` (finalize_caps, used by both `from_args` :764 and `from_profile` :1251), `sandbox_prepare.rs:768` (post-CWD/pack re-validation using `prepared.deny_paths`), and a test-only call `capability_ext.rs:1561`. `PreparedCaps::deny_paths` (`capability_ext.rs:632-641`) is populated at :769 and :1262; the re-validation precedent test is `test_prepared_caps_deny_paths_catch_post_profile_cwd_overlap` (~:2103-2153).
- Upstream's main also still has `if cap.is_file { continue; }` but returns early only on macOS (`cfg!(target_os = "macos")`), so the fork's `!linux` gate is a fork divergence. `[VERIFIED: gh api nolabs-ai/nono policy.rs]`

### 2. Windows launch paths and the choke point (D-03)
| Launch path | Caps finalized at | Deny set used | Reaches `validate_deny_overlaps` today? |
|---|---|---|---|
| `nono run`, `nono wrap`, `nono shell`, supervised (`execute_sandboxed`) | `prepare_sandbox_with_context` (`sandbox_prepare.rs:431`) -> `CapabilitySet::from_profile/from_args` -> `finalize_caps`, then CWD grant, then `sandbox_prepare.rs:768` | groups + profile `add_deny_access` | yes, but no-op on Windows |
| Hook tool-wrapping (Claude Code PreToolUse) | `claude_code_hook.rs` rewrites the Bash command to a `nono run ...` subprocess (`:268,383,406`), so it is a *separate nono process* running the row above | same | inherits |
| `--config <manifest>` branch | `sandbox_prepare.rs:440-494`: expands `fs.deny` paths then `CapabilitySet::try_from(&manifest)`; `manifest_convert.rs:37-39` says deny is "handled at the CLI/profile level" but this branch never does; returns early with `deny_paths: Vec::new()` | none | **NO. Finding F-1: manifest `filesystem.deny` is silently dropped on every platform.** |
| `nono agent launch` -> `nono-agentd` | `agent_daemon/control_loop.rs:487 handle_launch` -> `build_daemon_capability_set` (`agent_daemon/mod.rs:156`) -> `launch_agent(caps)` (`agent_daemon/launch.rs:634`) | **none: no policy groups are resolved; caps are exe-parent (Read), SystemRoot/System32/SysWOW64 (Read), interpreter dirs, per-tenant workspace** | **NO. Finding F-2.** |
| `nono shell` PTY (BrokerLaunch) / non-PTY broker (BrokerLaunchNoPty) | same `prepare_sandbox` as run; arm chosen later by `select_windows_token_arm` | same | inherits |
| `nono why` | `why_runtime.rs:191,217` call `from_profile/from_args` directly (query only, no launch) | same | runs `finalize_caps`, so after D-01 `nono why` on an overlapping profile errors on Windows exactly as it does on Linux today |

**Recommended choke point:** a single `enforce_deny_within_allow(&DenySet, CapabilitySet) -> Result<ValidatedCaps>`; `finalize_caps`, the `sandbox_prepare.rs:768` re-validation, the manifest branch (parse `fs.deny` into the same `DenySet`), and `build_daemon_capability_set` (resolve the `default` profile's deny groups into a `DenySet`; promote the `#[cfg(test)]` `resolve_deny_paths_for_groups` at `policy.rs:1330`) all call it. `LaunchPlan.caps` (`launch_runtime.rs:36-39`) and `launch_agent(..., caps, ...)` take `ValidatedCaps`. Also keep the CWD-after-finalize ordering: the check must run after the last grant is added (it already does at :768; the typestate must be minted there, not in `finalize_caps`).

### 3. D-02: built-in profile x group enumeration on Windows
Method: resolved each of 19 built-in profiles as `default.security.groups + own groups`, kept groups whose `platform` is None or `windows`, expanded `~`/`$HOME` to one home root, compared deny entries to allow entries (group allows, `filesystem.*`, `policy.add_allow_*`) by lower-cased components. Script in the research scratchpad; reproducible by re-running the same logic.

- Windows-applicable groups with denies: `deny_credentials` (20 paths), `deny_shell_history` (4), `deny_shell_configs` (13) = 37 deny paths in every profile.
- Windows-applicable allows: `system_read_windows` (`C:/Windows`), `user_tools`, `node_runtime`, `python_runtime`, `rust_runtime`, `go_runtime`, `bun_runtime`, `mise_manager`, `git_config`, plus profile `filesystem.allow/allow_file` (`$HOME/.claude`, `$HOME/.cache/claude`, `$XDG_CONFIG_HOME/nono/profiles`, `$HOME/.codex`, `$HOME/.openclaw` ..., `C:\Windows\System32` for the `nono-ts-wfp-test-*` profiles).
- **Result: 0 conflicts for all 19 profiles** (also with equality counted as a conflict). Nearest misses are siblings, not children: `~/.npm` vs deny `~/.npmrc`; `~/.bun` vs `~/.bunfig.toml`; `~/.config/mise` vs `~/.config/gcloud`. So **no `policy.json` change is required for D-02**; the deliverable is the test.
- Runtime-only conflicts remain possible and are the real exposure: `--allow-cwd`/prompted CWD when the workdir is `~` or contains a denied dir, `--workspace`, and user profiles. The check handles those; the built-in data does not.
- `test_all_groups_no_deny_within_allow_overlap` is at `policy.rs:2787`. It filters `platform.is_none() || == "linux"` and treats equality as a violation (`!deny_path.starts_with(allow_path)` at :2861). **Extension:** make the platform set a parameter (`["linux"]`, `["windows"]`), add a per-profile pass (resolve `default + own` groups plus the profile's `filesystem.*` allows through `expand_vars`) so profile-level allows are covered (the current test sees group allows only), compare through the shared helper, and keep the ENV_LOCK. Add a case-variant fixture so the test is not vacuous on Windows. Sibling test, not a rewrite, to keep the Linux assertion byte-stable.

### 4. D-04: is a read-deny OUTSIDE every allow enforced, per token arm?
Selector: `exec_strategy_windows/launch.rs:1531-1574`.

| Arm (how reached) | Confinement | Read of a path outside every allow | Evidence |
|---|---|---|---|
| `AppContainer` (daemon `spawn_appcontainer_process_suspended`, `agent_daemon/launch.rs:~2480-2570`) | per-run lowbox, `CapabilityCount: 0`, package-SID DACL grants only | **Denied by the AppContainer access check** except objects readable by ALL APPLICATION PACKAGES / the package SID | ADR-119 §5; `windows.rs` Plan 10/05 corrections |
| `BrokerLaunchNoPty` (`prefers_low_il_broker && session_sid`, claude-code / `windows_low_il_broker` profiles) | broker Medium -> child per-run AppContainer lowbox at Low IL (`nono-shell-broker/src/main.rs:73-88`) | **Denied** (AppContainer) | broker comments + ADR-119 §2 |
| `BrokerLaunch` (PTY) | Low-IL primary token, **no AppContainer** (`launch.rs` CR-03.1 comment "the PTY shape creates no AppContainer") | **NOT restricted.** Low IL does not dominate Medium-labelled user files only for *writes* (NO_WRITE_UP); ordinary files carry no NO_READ_UP | `windows.rs:1016` "Read -> Low IL subject can read"; `:2134-2160` |
| `WriteRestricted` | restricted token, restricting SID | **NOT restricted**: restricting-SID pass checks WRITE access only | `windows.rs:2086-2090` |
| `LowIlPrimary` | Low-IL primary | **NOT restricted** (same as PTY broker) | `launch.rs:1481-1490` |
| `Null` (detached) | caller identity | unconfined | `launch.rs:1473` |

Conclusion: read-deny outside an allow is enforced ONLY on the two AppContainer arms; on four arms the confined child can read anything the user can read, and only *writes* are bounded (MIC `NO_WRITE_UP`). That is consistent with what D-01 does (refuse overlap at launch, claim nothing about reads outside allows).

**FINDING for the operator (D-04 over-claim; not fixed here):**
- Dev docs are honest: `docs/cli/development/windows-filesystem-parity-contract.mdx:41,78` ("not yet a full Windows-native read-deny boundary for arbitrary processes"; "relies on launch-time validation plus the low-integrity write boundary").
- The published page `docs/cli/internals/security-boundary.mdx:81-87` says the filesystem guarantee "is enforced by ... mandatory integrity levels + DACLs on Windows. All three enforce **which paths** a confined process may reach." That sentence is true for writes on every confined arm and for reads on the two AppContainer arms only. A reader can take it to mean confined Windows children cannot read outside their grants, which is false on `BrokerLaunch`/`WriteRestricted`/`LowIlPrimary`. The ADR-65 sentence immediately below (per-file read policy inside ONE directory not claimed) does not cover reads *outside* all grants.
- Related prior admission in-code: `windows.rs:2102-2132` (receipt sink "provides no read confidentiality").
- Recommended handling: record as a follow-up; wording fix needs the operator because it edits a published boundary statement (Phase 119 D-scope).

### 5. D-05/D-06: the #2019 spike (does a file grant defeat `filesystem.deny`?)
Semantics tested: deny dir `D`, explicit file cap `F` with `F.resolved` under `D`.
- **Linux: YES.** `validate_deny_overlaps` skips file caps (`:1364-1366`), Landlock attaches a path-beneath rule to the file inode, so the file is readable inside the denied dir. (Exact-equal file grants are removed by `remove_exact_file_caps_for_paths`, so only the *strictly under* case leaks.)
- **macOS: NO (reasoning, not run).** `crates/nono/src/sandbox/macos.rs:587-620` emits file/read allows first; `:677-692` places platform deny rules AFTER ("last-match-wins: deny overrides preceding write-allows"); `find_denied_user_grants` (`policy.rs:1423-1451`) already reports exactly this shape as "blocked grant" via `cap.resolved.starts_with(deny_path)`. Only `bypass_protection` emits a later narrower allow (`policy.rs:1211-1239`).
- **Windows: YES once D-01 lifts the gate; today unreported either way.** No backend carries deny into `Sandbox::apply` (doc at `policy.rs:1347-1352`), so the file grant is honored by the DACL/label grant and the deny is inert.
- D-05 fix: in the same loop, for file caps test `cap.resolved` under `deny_path` (strictly under; equality stays on the existing exact-removal path) and record the conflict. This mirrors `find_denied_user_grants`, so factor ONE predicate "grant overlaps deny" used by both (class rule).
- Spike artifact to produce: `.planning/phases/126-path-semantics-adaptations/126-SPIKE-2019.md` (yes/no per platform + the lines above).

### 6. D-08: canonicalizer, case-insensitive helper, deny-matching sites
- Canonicalizer: `nono::try_canonicalize` (`crates/nono/src/path.rs:15`, ancestor-walk) over `std::fs::canonicalize`, which on Windows returns `\\?\`-prefixed final paths; host-verified 8.3 expansion and on-disk case.
- Existing Windows comparison helpers (THREE copies, finding F-11):
  1. core `windows_paths_equal_case_insensitive` / `windows_paths_start_with_case_insensitive`, `crates/nono/src/sandbox/windows.rs:417-458` (`pub(crate)`; verbatim-normalizing via `normalize_windows_path` :385; ASCII fold; tests :4528-4554).
  2. CLI `protected_paths::path_starts_with` (`protected_paths.rs:259-276`, Windows-only, ASCII fold, does NOT normalize verbatim itself; callers normalize).
  3. env-var case-insensitive matching in `launch.rs` (different domain, precedent only).
- **Recommended home: core `crates/nono/src/path.rs`** as `pub fn paths_start_with(path, prefix) -> bool` and `paths_eq` (Windows: verbatim-strip + fold; elsewhere `Path::starts_with`), re-exported from `lib.rs`; delegate #1 to it (no behaviour change, existing tests keep passing) and replace #2. Rationale: pure normalization primitive (ADR-86 allows), already needed by core's own `covers_execution_dir`, and the CLI cannot reach a `pub(crate)` core helper.
- **Every deny-matching site that must use it:**
  - `policy.rs:1368` `validate_deny_overlaps` (and its `!= cap.resolved`)
  - `policy.rs:1431-1440` `find_denied_user_grants`
  - `policy.rs:1158-1186,1246` `apply_deny_overrides` (`canonical.starts_with(&cap.resolved)`, `deny_paths.iter().any(|d| d == &canonical)`, `retain(!dp.starts_with(..))`)
  - `policy.rs:1454-1471` `find_deny_group_for_path` (`expanded == deny_path`)
  - `capability.rs:1441-1450` `remove_exact_file_caps_for_paths` (`cap.original == *denied || cap.resolved == *denied`; core, so it needs the core helper directly)
  - `why_runtime.rs:295-304` `matching_deny_path` (its doc comment explicitly names this phase: "Refining Windows deny matching ... is Phase 126 WPATH-03")
  - `query_ext.rs:128-130` (bypass compare), `:162-168` (cap cover), `:211-217` (`unenforced_denies` overlap)
  - `config/mod.rs:216-239` `check_sensitive_path` (sensitive-path = same deny groups; case-sensitive `starts_with`)
  - `protected_paths.rs:86-154` (class sibling; already case-insensitive on Windows)
  - the 125 #1556 data path: `PreparedCaps.deny_paths` -> `launch_runtime.rs:272,490` -> `sandbox_state.rs:53,118-154` -> `why_runtime.rs:124,198,227`
- Class test: one test that feeds the SAME fixture (`C:\Users\X\.ssh` deny; allow spelled with different case, `\\?\`, 8.3) to each site and asserts all agree (125 D-04/D-18 style).

### 7. D-09: where load-time pattern rejection goes
- Fields: `FilesystemConfig` (`profile/mod.rs:609-697`) deserializes through `deserialize_conditional_path_vec` (:525, plain `Vec<String>`); `deny` drains into `profile.policy.add_deny_access` (`capability_ext.rs:1133-1148` reads `profile.policy.add_deny_access`; field list :906).
- Gate placement: add `validate_profile_path_patterns(&profile)` and call it from (a) `finalize_profile` (:3311, after `apply_platform_overrides` and after `extends` merge, beside `validate_profile_network_entries` :3342 -- the one place that sees the merged result) and (b) `parse_profile_bytes` (:3416) / `parse_profile_file` (:3466) for single-file fail-fast, mirroring how `validate_profile_no_proxy` is called at both. Built-in `policy.json` groups are data-trusted but should pass the same predicate in a test (not at runtime) so a bad data edit is caught.
- It must run twice: on the literal template at load (rejects `C:foo`, `\\.\`, `\??\`, `GLOBALROOT`, `~N`) AND on the post-expansion absolute string at launch (ADS `:` can arrive via `$VAR` / `expand_profile_path` at `capability_ext.rs:131`). The second run is where a `:` past the drive designator is rejected.
- 8.3 rule shape: per segment `^.{1,}~[0-9]+(\.[^.]*)?$`. This also rejects real names such as `backup~1`; acceptable for fail-closed, state it in the error.
- CLI path flags (`--allow` etc.) are not patterns, but the same predicate should run on the *deny* side from any source; allow-side drive-relative/ADS spellings are already rejected by `canonicalize` failing (`PathCanonicalization`) -- confirm by test rather than assume.

### 8. D-10: globs in the fork vs upstream, prefix, expansion point
- **Fork: no glob support (F-5).** `FilesystemConfig.deny` entries are literal; `add_deny_access_rules(path_str, ...)` (`policy.rs:728`) calls `expand_path` and pushes the string as a path. `*` is not rejected; it silently matches nothing. (`globset` is already a dependency of `nono-cli`, used by `trust_scan.rs` and proxy config.)
- **Upstream #1580 (read from nolabs-ai/nono main):** `expand_glob_path` (allow) and `expand_glob_deny_paths` (deny; also keeps matches that are symlinks resolving outside the walk root), `abs_glob`, `escape_glob_literal`; only `*` and `**` are wildcards, `?`/`[`/`]` are rejected; `literal_separator(true)`; literal prefix = text up to the last `/` before the first `*`, expanded with `expand_path`, used as the walk root; `add_glob_deny_rules` calls `add_deny_access_rules` per match, warns on Linux that coverage is build-time only, and emits a Seatbelt `(regex ...)` on macOS.
- **Recommended fork grammar (Windows+Linux; macOS see Open Question 3):** absolute patterns only; `*` (one segment) and `**`; `\` and `/` both separators (normalize before compile; `GlobBuilder::backslash_escape(false)` on Windows, matching globset's own default there `[CITED: docs.rs/globset GlobBuilder]`); `?`, `[`, `]`, `{`, `}` rejected; `.case_insensitive(true)` on Windows; UNC prefixes allowed (D-12) with the walk root taken after redirector canonicalization, refuse on failure.
- **Literal prefix computation:** split at the first `*`, back up to the previous separator, strip trailing separator, expand tokens/vars, then `try_canonicalize` (ancestor walk). That canonical root is the D-10 "deny root". It is also the directory to walk at launch.
- **Where expansion runs:** inside the caps-assembly step, right where `add_deny_access_rules` is called for profile denies (`capability_ext.rs:1139-1148`) and group denies (`policy.rs:535-538`), i.e. before `finalize_caps`; matches become `DenyRule::Path`, the canonical root becomes `DenyRule::GlobRoot{ pattern, root }`. Matches created mid-session are covered only by the root assertion, which is exactly D-11.
- Walk safety: bound the walk (entry cap + depth) and treat I/O errors during the walk as refusal, not skip (upstream's `read_dir` failure just `return`s). `[ASSUMED]` that a hostile tree can make an unbounded walk a startup DoS; add a cap regardless.

### 9. D-13: reparse primitives, hop cap, reading tags with windows-sys 0.59
- `crates/nono/src/undo/link.rs`: `is_reparse_attributes` (bit `0x400`), `is_link_or_reparse(meta)` (`is_symlink() || reparse bit`), `read_link_entry`, `open_regular_nofollow` (`FILE_FLAG_OPEN_REPARSE_POINT` `0x0020_0000`). Undo-internal (`pub(crate)`/snapshot-scoped); it conflates *all* reparse points as "link", which is the right call for a snapshot walker and the wrong one for D-13 (cloud placeholders must be plain files). **Share only `is_reparse_attributes`; do not reuse `is_link_or_reparse` for D-13.**
- Upstream: `MAX_SYMLINK_HOPS: usize = 40` in `crates/nono/src/path.rs`, and `u32 = 40` in `broker_path.rs`; upstream TRUNCATES silently at the cap. `[VERIFIED: gh api nolabs-ai/nono]` Keep **40** (no Windows reason to be lower; NT permits a deeper chain, `[ASSUMED]` 63, but failing closed at 40 is the conservative direction). Fork deviation: exceeding the cap is an error (D-13).
- Classification with std only (host-verified 2026-10-20): junction `jt/junc` -> `is_symlink=true`, attrs `0x410`; WindowsApps `python.exe` (AppExecLink) -> `is_symlink=false`, attrs `0x420`, reparse bit set. So `is_symlink()` == reparse point with the name-surrogate bit; follow it with `read_link()`; if `read_link` errors, fail closed. Non-surrogate reparse points are plain files (D-13), nothing to follow.
- If a raw tag is wanted (error text, or to name the tag): `GetFileInformationByHandleEx(h, FileAttributeTagInfo, ...)` fills `FILE_ATTRIBUTE_TAG_INFO{FileAttributes, ReparseTag}`; both symbols are in `windows-sys` 0.59 `Win32_Storage_FileSystem` (enabled in core). Constants `IO_REPARSE_TAG_SYMLINK=0xA000000C`, `IO_REPARSE_TAG_MOUNT_POINT=0xA0000003`, `IO_REPARSE_TAG_APPEXECLINK=0x8000001B` are in `Win32_System_SystemServices` (enabled). `IsReparseTagNameSurrogate` is `tag & 0x20000000 != 0`; write it as a 1-line `const fn` (no windows-sys wrapper). `FSCTL_GET_REPARSE_POINT` needs `Win32_System_Ioctl` (not enabled) and is unnecessary.
- Name-surrogate tags worth naming in tests: `0xA0000019` GLOBAL_REPARSE, `0xA000001D` LX_SYMLINK (WSL), `0xA000001F` WCI_TOMBSTONE, `0xA0000022` PROJFS_TOMBSTONE, `0xA0000027` WCI_LINK. `[CITED: learn.microsoft.com MS-FSCC 2.1.2.1]` WSL symlinks are the realistic fail-closed case; they are hard to fabricate in a unit test, so test the classifier as a pure `fn classify(tag: u32)` over the table plus one live junction fixture (`undo/link.rs` fixtures already create junctions via `cmd /C mklink /J`).

### 10. D-14: argv from clap to `CreateProcessW` -- every lossy site
Types: clap `command: Vec<String>` (`cli.rs:3047` run, `:3101` another command, `:3334` learn, `:3935` agent `cmd`) -- clap's `String` parser rejects invalid Unicode, so lossless needs `Vec<OsString>` (and `value_parser!(OsString)`).
1. `cli.rs:3047,3101,3334,3935` `Vec<String>` argv declarations.
2. `command_runtime.rs:65-70,343-344,161` `OsString::from(String)` (already OsString, only lossless if fed from OsString).
3. `execution_runtime.rs:143-148` `to_string_lossy().into_owned()` builds `command: Vec<String>` -> `ExecConfig.command: &[String]` (`exec_strategy_windows/mod.rs:132`).
4. `exec_strategy_windows/mod.rs:532,1056,1135` `&config.command[1..]` into `prepare_runtime_hardened_args` and `build_command_line` (`launch.rs:1362`, `&[String]`).
5. `launch.rs:1312` `quote_windows_arg(&str)` (char-wise; needs a `u16` port).
6. `launch.rs:1431-1434` `build_broker_command_line`: `broker_exe.to_string_lossy()` and `a.to_string_lossy()` per broker arg (the broker `--shell` payload and `--cwd`).
7. `launch.rs:2550,2552` `application_name`/`current_dir_u16` via `to_string_lossy` (paths: lone surrogates in a directory name corrupt cwd).
8. `launch.rs:1364` program name lossy (resolved program).
9. Daemon: control pipe `cmd: Vec<String>` (`control_loop.rs:490,510-511`), `launch_agent(args: Vec<String>)` (`launch.rs:634`), `build_command_line(exe, args)` (`launch.rs:~2538`). The wire protocol is string-typed; losslessness there needs a protocol decision (Open Question 5), not just a type change.
Not argv but same class: `std::env::vars()` (`launch.rs:733`, Pitfall 6). Audit/diagnostic strings (`execution_runtime.rs:100` `file_name()?.to_str()?`) are display-only and may stay lossy provided they use an escaped form.

### 11. D-15: Windows child env builders, `PWD`, `=X:`
- Direct/supervised/broker: ONE builder, `build_child_env` (`launch.rs:731`) + `append_windows_runtime_env` (:861); the broker arms clone it (`broker_env_pairs = env_pairs.clone()`, :2463) so the broker's env IS the child's. `build_windows_environment_block` (:1284) dedupes case-insensitively and sorts.
- `PWD`: **not** in the skip-list (list :738-770 verified), so an inherited MSYS/Cygwin `PWD` passes through unchanged. `=X:` vars: `std::env::vars()` yields them (they start with `=`), they are not skipped, so the parent's per-drive cwd entries propagate. `[ASSUMED]` std includes leading-`=` entries on Windows; the RED test will prove it.
- Daemon: `CreateProcessW(..., lpEnvironment = NULL, lpCurrentDirectory = NULL, ...)` (`agent_daemon/launch.rs:~2563-2570`) so the agent inherits the **daemon's** environment and cwd, not the launcher's and not the per-tenant workspace (finding F-2b). D-15's "every launch path" therefore means: the daemon needs an env block built through the same finalizer plus an explicit `lpCurrentDirectory = workspace`.
- **Trust problem next door (F-4):** `sandbox_prepare.rs:407-419 resolved_workdir` takes `PWD` BEFORE `current_dir()` on every platform, and that value picks the directory that receives the CWD capability. On Windows `PWD` is set only by MSYS-style shells (often POSIX form `/c/...`, `[ASSUMED]`), so honoring it can fail to canonicalize (`PathCanonicalization` error) or grant a different directory than the real cwd. Recommend: on Windows ignore `PWD` in `resolved_workdir`, use `current_dir()`; RED test with a lying `PWD`.
- Single finalizer: `finalize_child_cwd_env(env_pairs: &mut Vec<(OsString,OsString)>, workdir: &Path)` -> drops `=X:` pairs, rewrites `PWD` only if present, sets `=<workdir drive>:` to workdir. Called from `build_child_env` and the new daemon env block. A class test enumerates both.

### 12. D-16: the "write_file wiring" copy path -- ABSENT
`crates/nono-cli/src/wiring.rs` (622 lines) contains only `ExecuteOptions { allow_unmanaged_identical_write_files }` (a stub), `validate_target_path`, `atomic_write_yaml`, `merge_yaml_values`, `apply_yaml_merge`. Its header and `package.rs:9-30` state the `WriteFile`/`JsonMerge` execute path "is deferred to v2.5-FU-3" (`package_cmd.rs:917-934` threads `force` into the stub and only logs it). `rg 'sync_permissions|safe_perms'` -> no hits. The closest analogue is `package_cmd.rs:1546-1560 copy_path` (`fs::copy`, no permission handling; `ensure_executable` is `#[cfg(unix)]`) and `exec_strategy_windows/network.rs:104,161` (`fs::copy` of programs into a staging dir).
- Disposition recommendation: **#1807 -> ALREADY SAFE / DEFER-with-guard (no copy path to fix)**. Ship a unit test on `copy_path` (the live analogue) asserting (a) the read-only attribute survives, and (b) the destination has no explicit ACE copied from a source that was given one. `CopyFileExW` preserves "extended attributes, ... NTFS alternate data streams, security resource attributes, and file attributes" and **fails `ERROR_ACCESS_DENIED` if the destination exists with READONLY/HIDDEN** `[CITED: learn.microsoft.com CopyFileExW remarks]`. Two consequences the planner should know: it copies **alternate data streams** (including `Zone.Identifier`) -- relevant to the ADS theme -- and re-installing over a read-only destination errors. Whether the DACL is copied is not stated on that page; `[ASSUMED]` it is not (destination inherits from parent), so the D-16 "no explicit ACE copy" claim must be proven by the test on the host, not asserted.

## Refutations and Corrections to CONTEXT

1. **D-13 AppExecLink is not a name-surrogate tag.** `IO_REPARSE_TAG_APPEXECLINK = 0x8000001B` has bit `0x20000000` clear; host-verified `is_symlink()==false` for `WindowsApps\python.exe`. D-13 says "any other name-surrogate tag, AppExecLink included, fails closed", which is self-contradictory. Safest consistent reading: AppExecLink falls in the "non-name-surrogate = plain file" branch (the OS never resolves it to another filesystem path on open; opening it without `OPEN_REPARSE_POINT` fails `ERROR_CANT_ACCESS_FILE`). If the operator wants AppExecLink fail-closed anyway it needs an explicit tag check (`0x8000001B`), which needs the raw tag read. **Planner: confirm with operator before locking.** `[CITED: MS-FSCC reparse tags]`
2. **D-03/CONTEXT code context says "the check already exists for Linux and needs its platform gate and comparison widened".** True for the run/shell path, but it also needs to be *added* to the manifest branch and the daemon (F-1, F-2). Not a refutation of intent, a scope widening.
3. **D-10/CONTEXT "#1580 upstream vs fork" implies an existing glob representation to refine.** There is none in the fork (F-5).
4. **CONTEXT line numbers** held up: `policy.rs:1355`, `:2787`, `capability_ext.rs:632-641`, `:1283-1300`, `:2103` are all accurate as of HEAD `f59a3f36`; `launch.rs:1415-1428` is now `:1426-1435`.

## Additional Findings (Operator-visible, not in CONTEXT)

| # | Finding | Evidence | Disposition proposal |
|---|---|---|---|
| F-1 | Manifest (`--config`) `filesystem.deny` is dropped on every platform; branch returns `deny_paths: Vec::new()` and never validates | `sandbox_prepare.rs:458-464,494-525`; `manifest_convert.rs:37-39` | In scope under D-03: route through the choke point (RED test) |
| F-2 | Daemon path resolves no policy groups/deny; child inherits daemon env and cwd (`lpEnvironment`/`lpCurrentDirectory` NULL) | `agent_daemon/mod.rs:156-310`; `agent_daemon/launch.rs:~2563-2570` | Check: in scope (D-03). Env/cwd: in scope (D-15). Full env sanitization of the daemon child: operator call (security-relevant, larger) |
| F-3 | `std::env::vars()` can panic on non-Unicode environment | `launch.rs:733` | Fold into D-14 (same plan) |
| F-4 | `resolved_workdir` prefers `PWD` over `current_dir()` on Windows | `sandbox_prepare.rs:407-419` | Fold into D-15 |
| F-5 | Glob in `filesystem` fields is entirely absent; a `*` in a deny entry is silently inert on all platforms | grep for glob in `policy.rs`/`profile`; `add_deny_access_rules` :728 | WPATH-01 scope is net-new (L); see Open Question 1/3 |
| F-6 | Dir grant EQUAL to a deny path is not flagged (`&& *deny_path != cap.resolved`) though the group test treats equality as a violation | `policy.rs:1368` vs `:2861`; also upstream | Recommend flagging equality for dir caps; changes Linux behaviour too; operator/planner confirm |
| F-7 | AppExecLink is not name-surrogate | see Refutations | confirm |
| F-8 | D-04 over-claim in published `security-boundary.mdx:81-87` | see section 4 | operator |
| F-9 | `nono why` doc/consts will go stale: `FILESYSTEM_DENY_ENFORCED = cfg!(macos)` (`why_runtime.rs:310`) comment says Windows does not carry deny paths; after D-01 overlap configs refuse at `from_profile`, so `why` errors for them; the "not enforced on this platform" note remains truthful for deny outside any allow | `why_runtime.rs:289-310` | Update comments/tests; do not flip the const |
| F-10 | `CopyFileExW` copies alternate data streams; fails on READONLY/HIDDEN destination | MS docs | Guard test (section 12) |
| F-11 | Three divergent Windows case-insensitive path compare copies | section 6 | Consolidate in plan 01 |

## State of the Art

| Old Approach | Current Approach | When Changed | Impact |
|--------------|------------------|--------------|--------|
| Fork: deny-within-allow check Linux-only | Refuse-to-start on Linux + Windows; macOS enforces natively | this phase (D-01) | Windows gets a launch-time assertion; no new read claim |
| Upstream #2019: grant wins, recorded (`EffectiveDenyPolicy`) | Fork: explicit grant under deny refuses unless overridden (D-05) | this phase | Documented divergence |
| Upstream symlink hops truncate at 40 | Fork fails closed at 40 | this phase (D-13) | Safer, may refuse deep chains |

**Deprecated/outdated:** the doc comments at `policy.rs:1347-1352` and `why_runtime.rs:306-310` describing Windows as "no-op until backend wiring exists".

## Assumptions Log

| # | Claim | Section | Risk if Wrong |
|---|-------|---------|---------------|
| A1 | `std::env::vars()` panics on non-Unicode entries | Pitfall 6 / D-14 | Low: RED test with a non-Unicode env var settles it; fix is harmless either way |
| A2 | `std::env::vars()` on Windows yields `=C:`-style entries | D-15 | Medium: if absent, stripping `=X:` is unnecessary but harmless; test will show |
| A3 | NT allows ~63 reparse hops per path | D-13 | Low: we fail closed at 40 regardless |
| A4 | MSYS/Cygwin `PWD` is POSIX-form (`/c/...`) when passed to native exes | F-4 | Medium: affects whether current behaviour errors or mis-grants; the RED test uses an explicit lying value so it does not depend on this |
| A5 | `CopyFileExW` does not copy the source DACL | D-16 | Medium: D-16's guard test must measure it on the host |
| A6 | Walking a hostile tree during glob expansion can be a startup DoS | D-10 | Low: bounded walk is cheap insurance |
| A7 | AppContainer arms deny reads outside grants except ALL APPLICATION PACKAGES objects | D-04 | Medium: taken from ADR-119/broker docs, not re-measured this session; operator may want a live probe before the finding is published |
| A8 | macOS answer to #2019 is "no" | section 5 | Low: code-cited (`macos.rs:677-692`), not executed; D-06 accepts reasoning + zigbuild compile check |
| A9 | `CompareStringOrdinal` approximates NTFS's `$UpCase` folding | Open Question 4 | Low |

## Open Questions

1. **Does WPATH-01 include allow-side globs?** `FilesystemConfig.allow/read/write` have no glob handling either. Requirement text says "filesystem fields"; CONTEXT only specifies deny behaviour (D-09..D-12). Recommendation: implement deny globs only; on Windows/Linux reject glob metacharacters in allow-side fields with a clear error (today they silently become `PathNotFound` skips via `try_new_dir`). Needs a one-line operator confirmation.
2. **Deny data model shape.** Options: (a) keep `Vec<PathBuf>` + add `deny_globs`; (b) one `DenySet { rules: Vec<DenyRule> }` replacing `Vec<PathBuf>` through `PreparedCaps`, `PreparedSandbox`, `ExecutionFlags` (`launch_runtime.rs:272`), `sandbox_state.rs:53`, `why_runtime.rs`. Recommendation (b) with `DenyRule::Path` keeping serialized form identical, to honor "no parallel model" (125 D-21). Larger blast radius (8 files) but one definition.
3. **macOS/Linux behaviour of the new shared glob parser.** Expansion is in shared `policy.rs`. Linux: assertion only (matches D-11). macOS: matches get `add_deny_access_rules` (kernel-enforced for existing files); future-created files are not covered without porting upstream's regex rule. CONTEXT says macOS unchanged. Recommendation: expand + deny existing matches on macOS, document the future-file gap, DEFER the regex port. Operator confirm.
4. **Case folding strength.** ASCII fold is enough when both sides canonicalize (disk case on both); it is NOT enough for UNC / unresolved paths with non-ASCII letters. Recommendation: use `CompareStringOrdinal` in core for Windows (adds feature `Win32_Globalization`), with an ASCII-only fast path; add a non-ASCII case test.
5. **Daemon wire protocol and OsString.** `cmd: Vec<String>` over the control pipe cannot carry lone surrogates. Either accept lossy-by-protocol for daemon launches (document, fail closed on non-representable args: refuse, never lossy-substitute) or extend the frame. Recommendation: refuse.
6. **Directory-equality (F-6)** and **exact-equal file grant silent removal**: `remove_exact_file_caps_for_paths` silently drops an explicit `--read-file X` when `X` is itself a deny path. D-05 says explicit file grant inside a denied path refuses; the equal case silently drops instead. Recommend: keep silent drop for *inherited/group* file caps, refuse for user-intent file caps (matches macOS `blocked_grants` reporting). Planner/operator decide.

## Environment Availability

| Dependency | Required By | Available | Version | Fallback |
|------------|------------|-----------|---------|----------|
| Rust toolchain | all | yes | cargo/rustc 1.98.1 | — |
| `cross` + Docker daemon | linux-gnu clippy and `cross test` for the #2019 Linux answer | yes | cross 0.2.5; Docker server 29.7.2 responding | — |
| `cargo-zigbuild` + `zig` | darwin clippy | yes | 0.23.0 / zig 0.16.0; `SDKROOT` unset | — |
| `gh` CLI | upstream refs | yes | used this session | — |
| `python` | scratch analysis only | yes | 3.12 (`python3` is a Store stub; use `python`) | — |
| `make` | Makefile targets | **no** | — | invoke the underlying `cargo` commands directly |
| Live Windows console (PowerShell) | UAT of broker/PTY arms | operator host | — | unit tests do not need it; broker runs fail `GLE=87` under git-bash |

**Missing dependencies with no fallback:** none. **With fallback:** `make` (use cargo directly).

## Validation Architecture

### Test Framework
| Property | Value |
|----------|-------|
| Framework | Rust built-in test harness (cargo test); `tempfile`; `proptest` available in `nono-cli` |
| Config file | none (workspace `Cargo.toml`); lints `-D warnings -D clippy::unwrap_used` |
| Quick run command | `cargo test -p nono-sandbox-cli --bin nono policy::tests:: ` (86 tests listed this session, selector verified to match) |
| Full suite command | `cargo test --workspace --all-targets` then the cross gates; Windows `--bin nono` baseline = 9 known failures |
| Cross gates | `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` and `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (`SDKROOT` unset); `policy.rs`, `capability_ext.rs`, `sandbox_prepare.rs`, `path.rs` all contain cfg-gated Unix code so the CLAUDE.md MUST applies |

Selector rules (each must run >= 1 test): library `-p nono-sandbox` (package is `nono-sandbox`, lib name `nono`); CLI `-p nono-sandbox-cli --bin nono <filter>`; proxy `-p nono-sandbox-proxy`. nono-cli has NO lib target. Always confirm with `-- --list` that the filter matches.

### Phase Requirements -> Test Map
| Req / Decision | Behavior | Test Type | Automated Command | File Exists? |
|---|---|---|---|---|
| D-01 | Deny dir under allow dir refuses on Windows; Linux text still accurate | unit | `cargo test -p nono-sandbox-cli --bin nono policy::tests::validate_deny_overlaps` | extend `test_validate_deny_overlaps_*` (:2636,:2687) — Wave 0 |
| D-01 text | Error names Windows rationale, not "Landlock ... on Linux" | unit | same filter | Wave 0 |
| D-02 | No Windows-resolved built-in has deny-within-allow (per profile, case-variant fixture) | unit | `... policy::tests::test_all_groups_no_deny_within_allow_overlap_windows` (new sibling) | Wave 0 |
| D-03 | Every launch path routes through the check; manifest and daemon included | structural + compile-time | `... launch_paths_route_through_deny_check` (new; scans `LaunchPlan {`/`launch_agent(`/`prepare_sandbox` callers) + typestate | Wave 0; perturb by removing a call |
| D-04 | Per-arm read-deny table is documented, not claimed | doc artifact | file-exists check on `126-D04-FINDING.md` | Wave 0 |
| D-05/D-06/D-07 | File grant under deny dir refuses; override lifts; spike artifact | unit | `... policy::tests::file_grant_inside_denied_dir_is_refused` on Windows host AND `cross test` for Linux | Wave 0 |
| D-08 | Case / `\\?\` / 8.3 / junction spellings all caught; every deny-matching site agrees | unit + class | `... deny_matching_sites_agree_on_windows_spellings` (new) | Wave 0 |
| D-09 | ADS, `C:foo`, `\\.\`, `\\?\GLOBALROOT`, `\??\`, `~N` rejected at load; plain `\\?\C:\x` accepted | unit | `... profile::tests::path_pattern_` (new) | Wave 0 |
| D-10 | Glob matches expanded; literal-prefix root refused under an allow dir; mid-session file case | unit | `... policy::tests::glob_deny_` (new) | Wave 0 |
| D-12 | UNC deny/allow compared case-folded; resolution failure refuses | unit | same filter | Wave 0 |
| D-13 | Junction chain hops each deny-checked; cap exceeded fails closed; non-surrogate tag is a plain file | unit (live junction fixture + pure `classify(tag)`) | `cargo test -p nono-sandbox path::` | Wave 0 |
| D-14 | Unpaired-surrogate argv survives to the UTF-16 command line (direct + broker); daemon refuses non-representable | unit | `cargo test -p nono-sandbox-cli --bin nono exec_strategy_windows::launch::` filter `command_line_` | Wave 0 |
| D-15 | `PWD` rewritten, `=X:` pruned, workdir drive set; both env builders; `resolved_workdir` ignores `PWD` on Windows | unit | `... build_child_env` / `resolved_workdir` filters | Wave 0 |
| D-16 | `copy_path` keeps read-only attr, adds no source explicit ACE | unit (Windows) | `cargo test -p nono-sandbox-cli --bin nono package_cmd::` | Wave 0 |
| WPATH-01 SC1 end to end | glob deny not evaded by case / 8.3 / ADS / `\\?\` / drive-relative / junction | integration | `cargo test -p nono-sandbox-cli --test deny_overlap_run` (existing file `crates/nono-cli/tests/deny_overlap_run.rs`; its header says the check is "a no-op" off Linux, update) | exists; extend |
| Cross-target | policy.rs/path.rs/capability_ext.rs cfg branches compile and lint on both Unix targets | lint | the two clippy commands above | n/a |

Every row: RED on the pre-change fork first, then a perturbation proof (revert the one line, expect RED), run sequentially, no `crates/` edits while a perturbation runs, `git checkout --` restore hazard (project memory).

### Sampling Rate
- **Per task commit:** the single new test filter + `cargo test -p nono-sandbox-cli --bin nono policy::tests::`
- **Per wave merge:** `cargo test --workspace --all-targets` (expect only the 9 baseline Windows failures) + `cargo fmt --all --check` + `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`
- **Phase gate:** the above + both cross clippy gates + `cross test -p nono-sandbox-cli --bin nono policy::tests::` (Linux answer for #2019) green before `/gsd-verify-work`; the 36-binary CLI sweep stalls ~25 min on this host, run it in the background.

### Wave 0 Gaps
- [ ] New tests listed above (all)
- [ ] `126-SPIKE-2019.md` and `126-D04-FINDING.md` artifact stubs
- [ ] Fixture helper for junction creation shared between `nono` and `nono-cli` tests (core's `undo/link.rs` fixtures are `pub(crate) #[cfg(test)]`, not reachable from the CLI test crate; duplicate a tiny helper or expose a `test-support` fn)
- [ ] Docs: `docs/cli/development/windows-filesystem-parity-contract.mdx` "Deny-Override Parity" section must change (it says Windows cannot express deny-within-allow and honors overrides only at preprocessing); `docs/cli/development/` is gitignored-but-tracked: use `git add -f`
- [ ] Docs: profile docs for glob deny (Windows + Linux), per D-11

## Security Domain

### Applicable ASVS Categories
| ASVS Category | Applies | Standard Control |
|---------------|---------|-----------------|
| V2 Authentication | no | — |
| V3 Session Management | no | — |
| V4 Access Control | yes | Fail-closed launch refusal on deny-within-allow; typestate choke point; no deny ACEs |
| V5 Input Validation | yes | D-09 pattern gate at profile load and post-expansion; component compare, never string prefix; `globset` with `literal_separator(true)` |
| V6 Cryptography | no | — |
| V12 Files and Resources | yes | Reparse/link chain handling fail-closed; canonicalize at the enforcement boundary (TOCTOU residual accepted, as in `undo/link.rs`) |

### Known Threat Patterns
| Pattern | STRIDE | Standard Mitigation |
|---------|--------|---------------------|
| Path equivalence evasion (case, 8.3, `\\?\`, junction, ADS, drive-relative, device namespaces) | Tampering / Elevation | Canonicalize both sides + one component-compare helper + load-time rejection |
| Glob evasion via files created mid-session | Tampering | D-10 literal-prefix root assertion; documented as launch-time assertion (D-11) |
| Silent downgrade (check skipped on manifest/daemon path) | Elevation | Typestate + class test with perturbation |
| Lossy argv/env substitution altering what runs | Tampering | OsString/UTF-16 end to end; refuse non-representable on the daemon wire |
| Attacker-influenced `PWD` selecting the CWD grant | Elevation | Ignore `PWD` for workdir on Windows (F-4) |
| Walk-based DoS on hostile trees during glob expansion | DoS | Bounded walk; error on I/O failure |
| Stale/explicit ACE copied onto new file (D-16) | Elevation | Never copy source explicit ACEs; destination inherits |

## Plan Breakdown (by CLASS, with waves and hazards)

Class rule per plan = the one invariant its tests assert across all mirror sites.

| Plan | Class / invariant | Decisions | Files (overlap note) | Wave |
|---|---|---|---|---|
| 126-01 Path primitive | "Two spellings of the same Windows path compare equal, and link chains are followed fail-closed, in exactly one implementation" | D-08 helper, D-12 UNC, D-13 | `crates/nono/src/path.rs`, `lib.rs`, `sandbox/windows.rs` (delegate), `protected_paths.rs` (replace copy). Owns `path.rs`. | 1 |
| 126-02 Deny model + pattern grammar | "A deny entry is either a literal absolute path or a validated glob; anything else is rejected at load" | D-09, D-10 grammar/expansion, Open Qs 1-3 | `profile/mod.rs`, `policy.rs` (new fns only), `sandbox_state.rs` if model shape changes | 2 (after 01: uses helper + hops) |
| 126-03 Check + choke point + #2019 | "No launch path obtains caps without `enforce_deny_within_allow`; grant-overlaps-deny predicate is shared by refuse (Linux/Windows) and report (macOS)" | D-01, D-03, D-05, D-06, D-07 | `policy.rs` (rewrite of `validate_deny_overlaps`, `find_denied_user_grants`), `capability_ext.rs`, `sandbox_prepare.rs` (manifest branch :458-525, revalidate :768), `launch_runtime.rs`, `agent_daemon/mod.rs`, `agent_daemon/control_loop.rs`, `agent_daemon/launch.rs` signature, `why_runtime.rs`, `query_ext.rs`, `capability.rs` (core `remove_exact_file_caps_for_paths`) | 3 |
| 126-04 Built-in data + test | "No Windows-resolved built-in trips the check" (expected: test only, no data change) | D-02 | `policy.rs` tests module only | 4a (after 03; same file, tests region) |
| 126-05 Launch fidelity | "argv and cwd/env reach `CreateProcessW` unaltered, on every launch path" | D-14, D-15, D-16 guard | `cli.rs`, `command_runtime.rs`, `execution_runtime.rs`, `exec_strategy_windows/{mod,launch}.rs`, `agent_daemon/launch.rs` (spawn fn), `sandbox_prepare.rs` (`resolved_workdir` :407-419), `package_cmd.rs` (guard test) | 4b (after 03) |
| 126-06 Docs + artifacts | "Published/dev docs state the new behaviour and the D-04 table; spike result recorded" | D-04 finding, D-06 artifact, D-11 docs | `docs/cli/development/windows-filesystem-parity-contract.mdx` (git add -f), profile docs, `126-SPIKE-2019.md`, `126-D04-FINDING.md` | 5 |

**Wave hazards (read-before-write, per the P116 lesson; `files_modified` are not enough):**
- 03 mints `ValidatedCaps` and changes the `launch_agent` signature; 05 changes the same function's `args` type and the spawn fn in the same file. Same-wave would collide on signature; keep 05 after 03. 05's daemon env/cwd work *reads* the `ValidatedCaps` plumbing from 03.
- 03's structural test *reads* `agent_daemon/launch.rs`, `sandbox_prepare.rs`, `launch_runtime.rs` (to enumerate construction sites). 05 later edits `sandbox_prepare.rs` and `agent_daemon/launch.rs`; the scan must therefore be re-run (not re-written) at the 05 gate. Make the scan pattern-based, not line-number-based.
- 02 produces the `DenyRule`/`DenySet` type that 03 consumes; 03 must not be planned against a guessed shape. 02 owns the type definition; 03 only imports.
- 04a and 05 are file-disjoint EXCEPT nothing in `policy.rs` tests vs `sandbox_prepare.rs`; safe to run parallel.
- `include_str!`-based scans need LF endings: write files in binary-safe LF mode.
- No `crates/` edits while a perturbation run is in flight (restore hazard).

## Sources

### Primary (HIGH confidence)
- Repository code reads at HEAD `f59a3f36` (cited file:line above).
- Host experiments 2026-10-20 (rustc): `Path::starts_with` verbatim/case/ADS/`~N` behaviour; `canonicalize` 8.3 expansion and case normalization; `is_symlink()` for junction vs AppExecLink.
- `gh api nolabs-ai/nono` `crates/nono/src/path.rs` (`MAX_SYMLINK_HOPS = 40`, `collect_symlink_hops`) and `crates/nono-cli/src/policy.rs` (`expand_glob_deny_paths`, `add_glob_deny_rules`, `validate_deny_overlaps`).
- [MS-FSCC 2.1.2.1 Reparse Tags](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-fscc/c8e77b37-3909-4fe6-a4ea-2b9d423b1ee4) (tag values, name-surrogate bit).
- [Reparse Point Tags](https://learn.microsoft.com/en-us/windows/win32/fileio/reparse-point-tags) (N bit, `IsReparseTagNameSurrogate`).
- [CopyFileExW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-copyfileexw) remarks.
- [globset GlobBuilder](https://docs.rs/globset/latest/globset/struct.GlobBuilder.html).
- `windows-sys` 0.59 source in the local cargo registry (symbols/features).

### Secondary (MEDIUM confidence)
- `proj/ADR-119-windows-technique-decision-log.md`, `docs/cli/internals/security-boundary.mdx`, `docs/cli/development/windows-filesystem-parity-contract.mdx` (claims audited, not re-measured).
- `.planning/quick/261014-jtz-.../261014-jtz-UPST13-FEATURE-REVIEW.md` rows #1580/#2019/#1776/#1564/#1521/#1807 and §4.4 NEP path-handling checklist (junctions, 8.3, ADS, UNC, `\\?\`, drive-relative, case).

### Tertiary (LOW confidence)
- None relied on without a tag; see Assumptions Log.

## Metadata

**Confidence breakdown:**
- Standard stack: HIGH — no new dependencies; versions verified from `Cargo.lock`/registry.
- Architecture: HIGH — launch paths and finalize sites enumerated at symbol level; typestate recommendation is design judgment.
- Pitfalls: MEDIUM-HIGH — Windows path behaviours host-verified; NTFS case-table and live AppContainer read denial not re-measured.

**Research date:** 2026-10-20
**Valid until:** 2026-11-19 (code-dependent; re-verify line anchors by symbol after any 125/127 merge touching `policy.rs` or `launch.rs`)
