# Phase 126: Path-Semantics Adaptations - Pattern Map

**Mapped:** 2026-10-20
**Files analyzed:** 22 new/modified (plans 126-01..06 per RESEARCH Plan Breakdown)
**Analogs found:** 20 / 22 (2 partial: glob expansion grammar, ValidatedCaps typestate)

Line numbers are as of HEAD 19b68be6. Re-locate by symbol, not by line, after any edit (125/127 merges).

## File Classification

| New/Modified File | Role | Data Flow | Closest Analog | Match Quality |
|---|---|---|---|---|
| `crates/nono/src/path.rs` (+`paths_start_with`, `paths_eq`, `collect_link_hops`, `classify_reparse_tag`) | utility (path primitive) | transform | `crates/nono/src/sandbox/windows.rs:385-458` (normalize + case-insensitive compare) and `crates/nono/src/undo/link.rs:14-56` (reparse primitives) | exact (compare), role-match (hops) |
| `crates/nono/src/lib.rs` (re-export) | config (re-export) | n/a | existing flat re-exports in `lib.rs` | exact |
| `crates/nono/src/sandbox/windows.rs` (delegate helpers) | utility | transform | itself (lines 417-458) | exact |
| `crates/nono-cli/src/protected_paths.rs` (replace `path_starts_with` copy) | utility | transform | itself (lines 258-288) | exact |
| `crates/nono/src/capability.rs` (`remove_exact_file_caps_for_paths`) | model (CapabilitySet method) | CRUD | itself (:1441-1450) | exact |
| `crates/nono-cli/src/profile/mod.rs` (D-09 `validate_profile_path_patterns`, D-18 allow-glob reject) | service (profile validation) | request-response (load/validate) | `validate_profile_no_proxy` / `validate_profile_network_entries` (:1788-1850) | exact |
| `crates/nono-cli/src/policy.rs` (DenyRule/DenySet, glob expand, `enforce_deny_within_allow`, shared overlap predicate) | service (policy) | transform + request-response | `validate_deny_overlaps` + `find_denied_user_grants` (:1339-1451) | exact |
| `crates/nono-cli/src/capability_ext.rs` (`ValidatedCaps`, `finalize_caps`, `PreparedCaps.deny_paths`) | model/service | request-response | `finalize_caps` (:1273-1313), `PreparedCaps::deny_paths` test (:2095-2160) | exact |
| `crates/nono-cli/src/sandbox_prepare.rs` (manifest branch :440-525, re-validate :768, `resolved_workdir` :407) | controller (prepare) | request-response | its own CLI branch re-validate at :762-770 | exact |
| `crates/nono-cli/src/launch_runtime.rs` (`LaunchPlan.caps: ValidatedCaps`) | model | request-response | `LaunchPlan` (:36-39) | exact |
| `crates/nono-cli/src/agent_daemon/{mod,control_loop,launch}.rs` (daemon check, env/cwd, argv refuse) | service | request-response (pipe) | `build_daemon_capability_set` (mod.rs:156), `launch_agent` (launch.rs:634) | role-match |
| `crates/nono-cli/src/why_runtime.rs`, `query_ext.rs`, `config/mod.rs` (deny-matching sites) | utility | request-response | `matching_deny_path` (why_runtime.rs:295) | exact |
| `crates/nono-cli/src/exec_strategy_windows/launch.rs` (`finalize_child_cwd_env`, wide argv, `build_child_env`) | service | transform | `build_child_env` (:731), `build_windows_environment_block` (:1284), `build_broker_command_line` (:1426) | exact |
| `crates/nono-cli/src/{cli,command_runtime,execution_runtime}.rs`, `exec_strategy_windows/mod.rs` (OsString argv) | controller/config | request-response | `build_broker_command_line` already takes `&[OsString]` | role-match |
| `crates/nono-cli/src/package_cmd.rs` (D-16 guard test on `copy_path`) | test | file-I/O | `copy_path` :1546-1560 (live analogue) | role-match |
| `crates/nono-cli/data/policy.json` | config | n/a | no change expected (D-02: 0 conflicts) | n/a |
| New tests in `policy.rs`, `profile/mod.rs`, `capability_ext.rs`, `launch.rs`, `path.rs` | test | n/a | see per-file below | exact |
| `crates/nono-cli/tests/deny_overlap_run.rs` (extend, drop Linux-only gate) | test (integration) | request-response | itself | exact |
| `126-SPIKE-2019.md`, `126-D04-FINDING.md` | doc artifact | n/a | none | none |
| `docs/cli/development/windows-filesystem-parity-contract.mdx`, profile docs | doc | n/a | existing page ("Deny-Override Parity"); `git add -f` | exact |

## Pattern Assignments

### `crates/nono/src/path.rs` : Windows-aware compare helper (utility, transform) -- plan 126-01

**Analog:** `crates/nono/src/sandbox/windows.rs:385-458`. Promote this to a `pub` core helper. Existing behaviour (verbatim strip, ASCII fold, component by component, never string prefix) must not change, so its tests at windows.rs :4528-4554 keep passing after delegation.

**Core pattern** (windows.rs:417-458, abridged):
```rust
fn normalize_windows_path(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") { return PathBuf::from(format!(r"\\{stripped}")); }
    if let Some(stripped) = raw.strip_prefix(r"\\?\") { return PathBuf::from(stripped); }
    /* else rebuild from components */
}
pub(crate) fn windows_paths_start_with_case_insensitive(path: &Path, prefix: &Path) -> bool {
    let path = normalize_windows_path(path);
    let prefix = normalize_windows_path(prefix);
    let mut path_components = path.components();
    let mut prefix_components = prefix.components();
    loop {
        match (path_components.next(), prefix_components.next()) {
            (_, None) => return true,
            (None, Some(_)) => return false,
            (Some(a), Some(b)) => {
                if !a.as_os_str().to_string_lossy().eq_ignore_ascii_case(&b.as_os_str().to_string_lossy()) { return false; }
            }
        }
    }
}
```
**Cross-platform shape to copy** (protected_paths.rs:258-281): `#[cfg(target_os = "windows")]` fold impl, `#[cfg(not(...))] path.starts_with(prefix)`. Keep the OS split inside the one helper only (RESEARCH anti-pattern). Add `paths_eq` as `start_with` both ways (protected_paths.rs:286-288 already does this).

**Canonicalizer to call before comparing:** `nono::try_canonicalize` (`crates/nono/src/path.rs:15`, ancestor-walk fallback).

**Third copy to delete:** `protected_paths.rs:258-288` (`path_starts_with`/`paths_equal`, the latter carries `#[allow(dead_code)]`, which CLAUDE.md discourages; replacing it removes that).

### `crates/nono/src/path.rs` : `collect_link_hops` / `classify_reparse_tag` (utility, file-I/O) -- plan 126-01

**Analog:** `crates/nono/src/undo/link.rs`. Share ONLY `is_reparse_attributes` (RESEARCH sec. 9: do not reuse `is_link_or_reparse` for D-13, because it conflates cloud placeholders with links).

**Primitive** (link.rs:14-24):
```rust
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
pub(crate) const fn is_reparse_attributes(attrs: u32) -> bool {
    attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0
}
#[cfg(windows)]
fn attributes(meta: &fs::Metadata) -> u32 { use std::os::windows::fs::MetadataExt; meta.file_attributes() }
#[cfg(not(windows))]
fn attributes(_meta: &fs::Metadata) -> u32 { 0 }
```
`is_symlink()` from std is exactly the name-surrogate set (host-verified); `read_link()` parses SYMLINK and MOUNT_POINT. D-13 per D-17: follow `is_symlink()` hops with `read_link`, cap 40 (error on exceed), `is_symlink()` true but `read_link` Err -> error, reparse-bit-only (AppExecLink, cloud) -> plain file. Pure classifier `const fn is_name_surrogate(tag: u32) -> bool { tag & 0x2000_0000 != 0 }` plus a `classify(tag)` table test (WSL `0xA000001D`, `0xA0000019` fail closed).

**Test fixtures to copy** (link.rs:111-191, `#[cfg(test)] pub(crate) mod fixtures`): `make_dir_link` (junction via `cmd /C mklink /J`, symlink on Unix), `make_file_link`, `assert_is_link`. Note: "Creation failure PANICS (a fixture that silently skips lets a containment test pass vacuously)". These are `pub(crate)` in core and unreachable from the CLI test crate, so path.rs tests can import `crate::undo::link::fixtures`, while CLI tests need a duplicated tiny helper (RESEARCH Wave 0 gap).

**Test shape** (link.rs:199-205): pure bit tests as plain `#[test]` over `u32`, then a live fixture with `TempDir`.

### `crates/nono-cli/src/profile/mod.rs` : D-09 pattern gate (service, request-response) -- plan 126-02

**Analog:** `validate_profile_no_proxy` / `validate_profile_network_entries` (mod.rs:1788-1835). Error type is `NonoError::ProfileParse(String)`; message names the offending entry AND the rule AND the remediation.

**Error shape to copy** (mod.rs:1793-1798, 1826-1830):
```rust
return Err(NonoError::ProfileParse(format!(
    "network.no_proxy entry '{no_proxy_entry}' overlaps network.allow_domain \
     entry '{host}' — a no_proxy bypass cannot cover ... (D-06). Remove ..., or remove ... including any inherited via `extends`."
)));
// and per-entry wrapping:
.map_err(|e| NonoError::ProfileParse(format!("network.no_proxy entry {entry:?}: {e}")))?;
```
New: `filesystem.deny entry {pattern:?}: <rule>` (rules: ADS `:`, drive-relative `C:foo`, device/NT namespace, literal `~N`); allow-side glob metachar -> `filesystem.allow entry ... glob is deny-only (D-18)`.

**Call-site placement** (mod.rs:3333-3343, in `finalize_profile`, after `merge_implicit_default_groups`, beside the other two validators):
```rust
validate_profile_no_proxy(&profile)?;
validate_profile_network_entries(&profile)?;
// add: validate_profile_path_patterns(&profile)?;
Ok(profile)
```
Also call from `parse_profile_bytes` (:3416) and `parse_profile_file` (:3466) for single-file fail-fast, mirroring how `validate_profile_no_proxy` is called at both. The same predicate must run again post-expansion at launch (`$VAR` can inject `:`). Add a data test that runs the predicate over `policy.json` groups (precedent: `include_str!("../../data/policy.json")` at mod.rs:9122/9629).

### `crates/nono-cli/src/policy.rs` : `enforce_deny_within_allow` (service, request-response) -- plan 126-03

**Analog:** `validate_deny_overlaps` (policy.rs:1355-1408). Keep the whole error shape: conflict `Vec<String>`, sort+dedup, `PREVIEW_LIMIT = 5`, "... and N more conflict(s)", trailing remediation sentence, `NonoError::SandboxInit`.

**What changes (the diff is small):**
```rust
pub fn validate_deny_overlaps(deny_paths: &[PathBuf], caps: &CapabilitySet) -> Result<()> {
    if !cfg!(target_os = "linux") { return Ok(()); }      // D-01: becomes linux || windows
    for deny_path in deny_paths {
        for cap in caps.fs_capabilities() {
            if cap.is_file { continue; }                  // D-05: file caps tested for cap.resolved under deny_path
            if deny_path.starts_with(&cap.resolved) && *deny_path != cap.resolved {   // D-08 helper; F-6 equality
                fatal_conflicts.push(format!("deny '{}' overlaps allowed parent '{}' (source: {})", ...));
```
Error text is hard-coded Linux/Landlock (policy.rs:1402-1407); needs a Windows branch ("deny-within-allow is not enforceable on Windows ... narrow the allow or use --bypass-protection / bypass_protection"). The existing integration test accepts `"Landlock deny-overlap"`, so keep that phrase on Linux.

**Shared predicate (class rule):** factor ONE "grant overlaps deny" predicate used by both `validate_deny_overlaps` (refuse) and `find_denied_user_grants` (report, policy.rs:1431-1440), which already encodes the file case:
```rust
if cap.is_file { cap.resolved.starts_with(deny_path) } else { deny_path.starts_with(&cap.resolved) }
```
Replace the `starts_with` calls with the core `paths_start_with` helper at every site listed in RESEARCH sec. 6 (policy.rs :1158-1186, :1246, :1454-1471; capability.rs:1441-1450; why_runtime.rs:295-304; query_ext.rs :128, :162, :211; config/mod.rs:216-239).

### `crates/nono-cli/src/capability_ext.rs` : choke point / `ValidatedCaps` (model, request-response) -- plan 126-03

**Analog (call order to preserve), `finalize_caps`** (capability_ext.rs:1283-1303):
```rust
policy::apply_deny_overrides(profile_bypass_protection, &mut resolved.deny_paths, caps)?;
policy::apply_deny_overrides(&args.bypass_protection, &mut resolved.deny_paths, caps)?;
caps.remove_exact_file_caps_for_paths(&resolved.deny_paths);   // D-22: user-intent exact match must refuse, group-originated keeps drop
policy::validate_deny_overlaps(&resolved.deny_paths, caps)?;
let blocked_grants = if cfg!(target_os = "macos") { policy::find_denied_user_grants(...) } else { Vec::new() };
```
**Re-validation precedent** (sandbox_prepare.rs:762-768): the check must run again after the CWD/pack grants. The typestate must be minted at that second site, not inside `finalize_caps`:
```rust
policy::validate_deny_overlaps(&prepared_deny_paths, &caps)?;
let protected_roots = protected_paths::ProtectedRoots::from_defaults()?;
```
**Manifest branch gap (F-1):** sandbox_prepare.rs:458-465 expands `fs.deny` paths and then `CapabilitySet::try_from(&manifest)` ignores them; the branch returns `deny_paths: Vec::new()` (:525). Route the expanded deny list into the same `DenySet` and the same check.

**Existing test to adapt (Linux-gated today), `test_prepared_caps_deny_paths_catch_post_profile_cwd_overlap`** (capability_ext.rs:2101-2159): profile with `exclude_groups: ["system_write_linux"]` + `add_deny_access`, `from_profile`, assert `prepared.deny_paths` contains the deny, add a CWD `FsCapability::new_dir(..., ReadWrite)`, call `validate_deny_overlaps(...).expect_err(...)`. Copy this for a Windows sibling, with the group exclusion adapted to the Windows system-read group, `#[cfg(any(linux, windows))]`, and `with_env_lock`.

### Structural class-rule tests (test, source scan) -- plans 126-03, 126-05

**Analog 1: production-slice split + call count** (capability_ext.rs:3125-3142):
```rust
#[test]
fn atomic_write_rule_sites_are_all_wired() {
    let full = include_str!("capability_ext.rs");
    let prod = full.split("\n#[cfg(test)]\nmod tests {").next().expect("production slice");
    let calls = prod.matches("add_atomic_write_rule(").count();
    let defs = prod.matches("fn add_atomic_write_rule(").count();
    assert_eq!(defs, 2, "one definition per cfg variant");
    assert!(calls - defs >= 6, "expected >= 6 call sites, found {}", calls - defs);
}
```
**Analog 2: function-body scan** (policy.rs:4235-4245, "no site may re-derive the leaf rule"):
```rust
let src = include_str!("policy.rs");
for name in ["fn apply_deny_overrides", "fn add_deny_access_rules"] {
    let start = src.find(name).expect("function present");
    let body_len = src[start..].find("\n}\n").expect("function end");
    let body = &src[start..start + body_len];
    assert!(!body.contains(".is_file()"), "{name} must use is_deny_leaf, not is_file()");
}
```
**Analog 3 (preferred for 126-03, the robust one): shared production scanner**, `crate::cfg_test_regions::scan_production` (cfg_test_regions.rs:976) with `scan.assert_split_is_correct(label)` (:850); used at output.rs:2436-2505. Copy its use: scan each of `sandbox_prepare.rs`, `launch_runtime.rs`, `agent_daemon/{mod,launch,control_loop}.rs`, `exec_strategy_windows/launch.rs` as production-only text via `include_str!` constants, call `assert_split_is_correct`, then enumerate construction sites by pattern (`LaunchPlan {`, `launch_agent(`, `prepare_sandbox`), never by line number. Cross-crate/dir `include_str!` precedent: `include_str!("../exec_strategy_windows/layer_registry.rs")` (agent_daemon/launch.rs:3806) and `include_str!("../../nono/src/sandbox/macos.rs")` (policy.rs:4581).

**Perturbation-proof shape** (agent_daemon/launch.rs:4279-4283, stated in the test doc comment): "Non-vacuity: verified manually ... by temporarily re-adding [the variant] ... and confirming the assertion below fails naming the mismatch, then reverting". Record it in the SUMMARY. Hazard (P115 V-01): never scan one function by name only. Also add the "anchor must be unique" idiom (`daemon_enum_segment`, launch.rs ~4240: `src.split("DAEMON-DECISION-ENUM").nth(1).expect(...)`) if a scan needs an anchor, so the test's own literal cannot self-match.

**Write files in LF/binary mode** or `include_str!` scans of CRLF break (D-00).

### `crates/nono-cli/src/policy.rs` tests : D-01/D-02/D-05 (test) -- plans 126-03, 126-04

**Analog:** `test_validate_deny_overlaps_detects_conflict` / `_no_false_positive` (policy.rs:2635-2723). Copy: `tempfile::tempdir()`, `FsCapability::new_dir(dir.path(), Read)`, build the deny child from `cap.resolved` (not the raw tempdir, so macOS `/tmp` canonicalization does not bite), `caps.add_fs(cap)`. Note the current test hard-codes "no-op on macOS/Windows" in its else-branch (:2681-2683) and re-implements the predicate inline (:2660-2664); both must be rewritten: Windows must now `expect_err`, and the inline copy of the predicate should call the shared predicate instead (class rule). The no-false-positive test uses `PathBuf::from("/home/secret")` (a Unix literal); on Windows use a tempdir sibling.

**D-02 sibling test:** copy `test_all_groups_no_deny_within_allow_overlap` (policy.rs:2787-2873) as a sibling, do not rewrite it. Reuse: `crate::test_env::ENV_LOCK` guard (poison-tolerant `match ... Err(p) => p.into_inner()`), `load_embedded_policy()`, `expand_path`, `should_skip_group_allow_path`, the two `Vec<(String, PathBuf)>` collections. Change: platform predicate `g.platform.is_none() || g.platform.as_deref() == Some("windows")`, compare via the core helper (so a case-variant fixture is not vacuous), add a per-profile pass (default + own groups + `filesystem.*` allows through `expand_vars`).

**D-05 RED test:** sketch in RESEARCH "Code Examples" (`file_grant_inside_denied_dir_is_refused`), uses `FsCapability::new_file`, `cap.source = CapabilitySource::User`, `nono::try_canonicalize(&denied)`. Perturbation: restore `if cap.is_file { continue; }`.

**Integration test:** `crates/nono-cli/tests/deny_overlap_run.rs` is `#![cfg(target_os = "linux")]` with header text "validate_deny_overlaps is a no-op" off Linux (:14-17). Copy its helpers (`nono_bin()`, `setup_isolated_home()`, `run_nono(...)` with `.env("PWD", cwd)` at :58) and extend for Windows (loosen cfg to `any(linux, windows)`, replace `/bin/cat` with a native Windows binary, assert the new Windows-accurate message). Keep the assertion `!stdout.contains("fake-test-secret")`. Caution: line 58 shows `PWD` is intentionally set because `derive_workdir`/`resolved_workdir` prefers `$PWD`; D-15/F-4 changes that on Windows.

### `crates/nono-cli/src/exec_strategy_windows/launch.rs` : D-14/D-15 (service, transform) -- plan 126-05

**Env builder analog:** `build_child_env` (launch.rs:731-870) iterates `std::env::vars()` (:733; Pitfall 6, panics on non-Unicode, switch to `vars_os`), drops entries via `should_skip_env_var(&key, &config.env_vars, &[... allow-list literals ...])`; `PWD` is not in the list so it passes through. Add one `finalize_child_cwd_env(&mut env_pairs, workdir)` called from `build_child_env` and the new daemon env block; copy the case-insensitive key idiom from `build_windows_environment_block` (:1284-1310):
```rust
let folded = key.to_ascii_lowercase();
if seen_keys.insert(folded) { ... }
```
Block encoding precedent: `OsStr::new(&pair).encode_wide()` then `push(0)`.

**Argv analog:** `build_broker_command_line(broker_exe, args: &[OsString])` (:1426-1440) already accepts `OsString` but then does `a.to_string_lossy()` into `quote_windows_arg(&str)` (:1312-1337). Port `quote_windows_arg` to operate on `&[u16]`/`&OsStr` (keep the backslash/quote algorithm byte-identical, same tests), and make `build_command_line(resolved_program, args: &[String])` (:1362) take `&[OsString]`. Remaining lossy sites: RESEARCH sec. 10 items 1-9.

**Test analogs:**
- argv: `build_broker_command_line_appends_argv_args_with_quoting` (launch.rs:6568-6604): build `Vec<OsString>`, call, `decode_wide(&wide)`, assert on substrings. For D-14 use `OsString::from_wide(&[0x61, 0xD800, 0x62])` and compare the raw `u16` vector, NOT `decode_wide` (lossy).
- env: `test_windows_deny_strips_matching_env_vars` (:6819-6847): `let _lock = lock_env(); let _guard = EnvVarGuard::set_all(&[(K, V)]);` then `make_minimal_exec_config(&command, resolved_program, &caps, current_dir, None, Some(vec![...]), vec![])` then `build_child_env(&config)` then `env_pairs.iter().any(|(k, _)| k == ...)`. Copy for `PWD` rewrite and `=C:` prune (EnvVarGuard must save and restore, per CLAUDE.md env rule; A2 says `=X:` visibility is unproven, so the test must set one explicitly).
- case-insensitive key matching: `test_windows_deny_pattern_matches_case_insensitively` (:6851-6878) and `.find(|(k, _)| k.eq_ignore_ascii_case("PATH"))` (:6781).

### `crates/nono-cli/src/package_cmd.rs` : D-16 guard test (test, file-I/O) -- plan 126-05

**Analog:** `copy_path` (package_cmd.rs:1546-1560, `fs::copy`; `ensure_executable` is `#[cfg(unix)]`). No "write_file wiring" copy path exists (wiring.rs is stubs). Recommend disposition ALREADY SAFE/DEFER with guard: test (a) read-only attribute survives, (b) destination has no explicit ACE from a source that was given one. Use `tempfile` + `std::fs::set_permissions`; measure the ACE claim on the host (A5 unproven).

### `agent_daemon` (service, request-response) -- plan 126-03/05

**Analog:** `build_daemon_capability_set` (agent_daemon/mod.rs:156) already builds caps from exe parent / SystemRoot / interpreter dirs / workspace, and embeds policy via `EMBEDDED_POLICY_JSON = include_str!(concat!(env!("OUT_DIR"), "/policy.json"))` (mod.rs:51); promote the `#[cfg(test)]` `resolve_deny_paths_for_groups` (policy.rs:~1330-1337: `let resolved = resolve_groups(policy, group_names, &mut tmp_caps)?; Ok(resolved.deny_paths)`) to production for the daemon deny set. `launch_agent(..., caps, ...)` (launch.rs:634) takes `ValidatedCaps`. The spawn call currently passes NULL `lpEnvironment`/`lpCurrentDirectory` (launch.rs ~2563-2570); build the block with `build_windows_environment_block`-style code, mirrored not shared (the daemon never `#[path]`-includes `exec_strategy_windows/`, see launch.rs:4316-4318), so the class test must scan both sites for `finalize_child_cwd_env`. D-21: argument not representable as UTF-8 on the daemon path -> `Err`, never lossy.

## Shared Patterns

### Fail-closed error shape
**Source:** `policy.rs:1379-1407` (`validate_deny_overlaps`) and `profile/mod.rs:1793-1798`
**Apply to:** every new refusal (overlap check, D-09 gate, glob expansion failure, hop cap, UNC resolution failure, daemon non-UTF-8 argv). Names the offending item, the rule, the covering item, and one remediation sentence; list previews capped at 5 with "... and N more". Error types: `NonoError::SandboxInit` (launch-time), `NonoError::ProfileParse` (load-time), `NonoError::PathCanonicalization` (resolution failure). Never skip silently, never `unwrap`.

### Component compare, canonicalize both sides
**Source:** `crates/nono/src/path.rs:15` (`try_canonicalize`) + windows.rs:385-458
**Apply to:** all deny-matching sites listed in RESEARCH sec. 6. No `str::starts_with`, no raw `Path::starts_with` on Windows (case-sensitive per component; `\\?\C:\x` != `C:\x`; `name:stream` is one component).

### Test hygiene
**Source:** policy.rs:2805 (`crate::test_env::ENV_LOCK`, poison-tolerant), launch.rs:6821-6822 (`lock_env()` + `EnvVarGuard::set_all`)
**Apply to:** any test that reads `HOME`/`TMPDIR`/`PWD`/env; save and restore. Tests use `.expect("...")` (allowed in test modules), production code has none. Every selector must run >= 1 test: `cargo test -p nono-sandbox-cli --bin nono <filter> -- --list` first.

### Perturbation proof
**Source:** agent_daemon/launch.rs:4279-4283 (documented in-test), policy.rs:4235 style
**Apply to:** every new discovery or scan test. Sequential, no `crates/` edits during a run, `git checkout --` hazard.

### Windows fixtures
**Source:** `undo/link.rs:111-191` (`fixtures::make_dir_link`, panic-on-failure, `assert_is_link`); `make_file_link` needs Developer Mode or elevation.
**Apply to:** junction-hop, 8.3, and chain tests.

## No Analog Found

| File / Concern | Role | Data Flow | Reason |
|---|---|---|---|
| Glob grammar + expansion (`*`, `**`, literal-prefix root, bounded walk) | service | transform | The fork has no glob support for `filesystem` fields (F-5). Use upstream `expand_glob_deny_paths` (nolabs-ai/nono policy.rs) via RESEARCH sec. 8, with `globset::GlobBuilder::literal_separator(true)`. In-tree `globset` users for compile/match idiom: `trust_scan.rs`, proxy config. |
| `ValidatedCaps` typestate | model | n/a | No existing typestate wrapper over `CapabilitySet`. Nearest precedent is the `PreparedCaps` struct with `deny_paths` (capability_ext.rs:632-641). Design from RESEARCH Pattern 1 plus the scan test. |
| `126-SPIKE-2019.md`, `126-D04-FINDING.md` | doc | n/a | New artifacts; content given in RESEARCH sec. 4, 5. |
| Reparse-tag raw read (`GetFileInformationByHandleEx`) | utility | file-I/O | Optional; std `is_symlink()` suffices. Only needed to name the tag in an error. |

## Metadata

**Analog search scope:** `crates/nono/src/{path.rs,capability.rs,sandbox/windows.rs,undo/link.rs}`, `crates/nono-cli/src/{policy,capability_ext,sandbox_prepare,protected_paths,profile/mod,cfg_test_regions,output}.rs`, `crates/nono-cli/src/exec_strategy_windows/launch.rs`, `crates/nono-cli/src/agent_daemon/`, `crates/nono-cli/tests/deny_overlap_run.rs`
**Files scanned:** ~16 read in part, plus 3 repo-wide greps for `include_str!` and compare helpers
**Pattern extraction date:** 2026-10-20
