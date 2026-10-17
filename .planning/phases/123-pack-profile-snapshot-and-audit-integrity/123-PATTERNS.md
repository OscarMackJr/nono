# Phase 123: Pack, Profile, Snapshot, and Audit Integrity - Pattern Map

**Mapped:** 2026-10-17
**Files analyzed:** 27 new/modified (grouped by plan class)
**Analogs found:** 25 / 27 (2 partial: see "No Analog Found")

Locations are by symbol; line numbers are hints from 2026-10-17 and will drift. Excerpts are from the working tree.

## File Classification

| New/Modified File | Role | Data Flow | Closest Analog | Match Quality |
|---|---|---|---|---|
| `crates/nono-cli/src/package.rs` (`validate_package_component`, `package_install_dir`, new `package_install_dir_for_removal`) | utility / validator | request-response | itself (`parse_package_ref`) + `nono::try_canonicalize` (`crates/nono/src/path.rs`) | exact (modify) |
| `crates/nono-cli/src/package_cmd.rs` (`run_update`, `run_remove`, `.staging` join) | controller | CRUD | `package_cmd.rs` `validate_path_within` + its symlink test | exact (modify) |
| `crates/nono-cli/src/policy.rs`, `command_runtime.rs`, `profile_runtime.rs` (raw-split callers) | service | request-response | `package::parse_package_ref` call sites | role-match |
| `crates/nono-cli/src/state_paths.rs` (new `DirSize`, `calculate_dir_size`) | utility | batch (tree walk) | `audit_session.rs::calculate_dir_size` + `rollback_session.rs::calculate_dir_size` (the code being replaced) | exact |
| `crates/nono-cli/src/audit_session.rs`, `rollback_session.rs`, `rollback_runtime.rs`, `audit_commands.rs`, `cli.rs` (`--max-total-size`) | service / controller | batch | existing `cmd_cleanup` + `AuditCleanupArgs` | role-match |
| `crates/nono/src/undo/link.rs` (new) | utility | transform | `agent_daemon/launch.rs` WR-33 reparse check | role-match |
| `crates/nono/src/undo/snapshot.rs` (4 `WalkDir` sites), `types.rs` (`SnapshotManifest.links`, `LinkEntry`) | service / model | file-I/O | `snapshot.rs` itself; `NetworkAuditDenialCategory` serde-default patterns in `types.rs` | exact (modify) |
| `crates/nono-cli/src/rollback_preflight.rs` | service | batch | `snapshot.rs` walk (must agree) | exact (modify) |
| `crates/nono-cli/src/exec_strategy.rs` (~2138), `exec_strategy_windows/mod.rs` (~1226) finalize call sites | controller | request-response | the two existing `finalize_supervised_exit(...)?` calls | exact (modify) |
| `crates/nono-cli/src/supervised_runtime.rs` (new `FINALIZATION_FAILURE_EXIT_CODE`, `exit_code_after_finalization_failure`) | utility | transform | `main.rs` exit mapping (only exits 1/2); no `const fn` code-mapper analog | partial |
| `crates/nono-cli/src/output.rs` (`print_session_finalization_failure`, `print_profile_save_failure`) | utility | event-driven (stderr) | `output.rs::print_attestation_downgrade_banner` | role-match |
| `crates/nono-cli/src/exec_strategy_windows/supervisor.rs` (`handle_windows_supervisor_message`, strict emit) | controller | request-response | the existing `emit_to_ledger` closure | exact (modify) |
| `crates/nono/src/audit.rs` (test-only golden vectors, `payload_tag`) | test | transform | `rust_compatibility_golden_vectors`, `policy_override_applied_*` tests; `assert_all_variants_covered` in `undo/types.rs` | exact |
| `crates/nono-cli/src/profile/mod.rs` (#1536/#1571/#1702/#1533/#1607/#1931) + `nono-profile.schema.json` | config / model | transform | `resolve_extends`, `validate_credential_key`, `validate_oauth2_auth`, `merge_profiles` | exact (modify) |
| `crates/nono-cli/src/exec_strategy/env_sanitization.rs`, `cli.rs`, `profile_runtime.rs` (#1692 env half) | utility | transform | `matches_env_var_patterns`, `validate_env_var_patterns` | exact (modify) |
| `crates/nono/src/env_glob.rs` (new), `scrub.rs`, `lib.rs` (#1917) | utility | transform | `scrub.rs` `ScrubPolicy` | role-match |
| `crates/nono-cli/src/hook_runtime.rs`, `hook_runtime_windows.rs`, `profile/mod.rs::expand_vars_with_home` (#1749) | utility | transform | `profile::expand_vars`, `config::nono_home_dir` | exact |
| `crates/nono-cli/src/profile_save_runtime` / `exec_strategy.rs::offer_profile_save_for_child` (#1804) | controller | request-response | the existing `?`-propagation site | exact (modify) |
| `123-PERTURBATION-EVIDENCE.md`, `123-INTEG06-DISPOSITIONS.md` (planning docs) | doc | n/a | Phase 122 `122-PERTURBATION-EVIDENCE.md`, `122-NETH05-DISPOSITIONS.md` | exact |
| Test files (integration) `crates/nono-cli/tests/finalization_exit.rs` | test | request-response | `crates/nono/tests/sigstore_golden.rs` (header/layout only) | partial |

## Existing error and containment building blocks (priority 1 and 2)

### NonoError variants to reuse (`crates/nono/src/error.rs`)
- `NonoError::PackageInstall(String)` (error.rs ~348): all pack grammar and containment errors. Already used by `parse_package_ref` / `validate_package_component`.
- `NonoError::ConfigParse(String)` (~141): malformed env-glob / profile grammar (D-02, D-14).
- `NonoError::ProfileInheritance(String)` (~162): D-13 fatal `extends` outside allowed roots. Name the profile and root in the message.
- `NonoError::Snapshot(String)`: used by `AuditRecorder` and snapshot walker for I/O failures.
- `NonoError::EnvVarValidation { var, reason }`: env-var validation (`config::validated_home`, `nono_home_dir`).
- `NonoError::HomeNotFound`: `nono_home_dir()` failure.
- Do not add new variants unless needed: `diagnostic_code()`/`remediation()` have exhaustive matches (error.rs ~462-545) and the C-FFI `map_error` has an exhaustive match; adding a variant forces updates in both. Research says `AuditLedgerCorrupt` is NOT needed.

### Error style to copy (`package.rs`, `validate_package_component`)
```rust
fn validate_package_component(label: &str, value: &str) -> Result<()> {
    if value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        Ok(())
    } else {
        Err(NonoError::PackageInstall(format!(
            "invalid package {label} '{value}': only alphanumeric, '-', '_' and '.' are allowed"
        )))
    }
}
```
Note: `all()` is vacuously true for empty, and `.`/`..` pass. D-04 additions go here, each arm returning `PackageInstall` naming label, value and the rule.

### Existing choke-point functions (to modify)
```rust
pub fn package_store_dir() -> Result<PathBuf> { Ok(nono_config_dir()?.join("packages")) }
pub fn package_install_dir(namespace: &str, name: &str) -> Result<PathBuf> {
    Ok(package_store_dir()?.join(namespace).join(name))
}
pub fn package_groups_path(namespace: &str, name: &str) -> Result<PathBuf> {
    Ok(package_install_dir(namespace, name)?.join("groups.json"))
}
```
`package_groups_path` already flows through `package_install_dir`, so it inherits the check.

### Canonicalize helper (`crates/nono/src/path.rs`, `try_canonicalize`)
```rust
pub fn try_canonicalize(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() { return canonical; }
    try_canonicalize_ancestor_walk(path)   // canonicalizes nearest existing ancestor, re-appends the rest
}
```
Use for the store-root-is-a-link comparison (works before the store exists). Apply the structural proof from RESEARCH "Pattern 1" first (remainder must be exactly two `Component::Normal`), then `canon_dir.starts_with(&canon_store)` (component-wise `Path::starts_with`, never string prefix).

### Existing containment-with-symlink test analog (`package_cmd.rs`, `validate_path_within_rejects_symlink_escape`)
```rust
let staging = tempfile::tempdir().expect("tempdir");
let outside = tempfile::tempdir().expect("outside");
...
#[cfg(unix)]
std::os::unix::fs::symlink(outside_target, &symlink_in_staging).expect("create symlink");
#[cfg(windows)]
{
    if std::os::windows::fs::symlink_dir(outside_target, &symlink_in_staging).is_err() {
        eprintln!("skipping symlink test ...");
        return;          // <-- DO NOT copy this skip: Phase 123 D-01/RESEARCH require FAIL, not skip
    }
}
let escape_attempt = symlink_in_staging.join("evil.bin");
assert!(validate_path_within(staging_root, &escape_attempt).is_err(), "...");
```
Copy the shape, but replace the early-return skip with a hard assertion that the fixture exists (empty-pass hazard).

## Windows junction / symlink fixture patterns already in repo (priority 3)

### Junction via `mklink /J` (`crates/nono/src/sandbox/windows.rs`, test helpers `try_create_junction`, `try_create_symlink_file`)
```rust
fn try_create_symlink_file(link: &Path, target: &Path) -> bool {
    match std::os::windows::fs::symlink_file(target, link) {
        Ok(()) => true,
        Err(err) => { eprintln!("skipping symlink escape test because symlink creation failed: {err}"); false }
    }
}

fn try_create_junction(link: &Path, target: &Path) -> bool {
    let Ok(output) = Command::new(system32_exe("cmd"))
        .args(["/c", "mklink", "/J", &link.to_string_lossy(), &target.to_string_lossy()])
        .output()
    else { eprintln!("skipping junction escape test because cmd/mklink is unavailable"); return false; };
    if output.status.success() { true } else { /* eprintln + */ false }
}
```
`system32_exe(name)` builds `%SystemRoot%\System32\<name>.exe` (windows.rs ~3340). These helpers live inside `#[cfg(test)] mod tests` of the core `windows.rs` and are private; Wave 0 needs a shared fixture helper (core `undo` tests and CLI tests are different crates, so duplicate or expose behind `#[cfg(test)]`/a dev-only test-support module). Change the "skipping" branches to panics/asserts for Phase 123 (assert `symlink_metadata(link).file_type().is_symlink()` after creation).

### Reparse attribute check precedent (`crates/nono-cli/src/agent_daemon/launch.rs`, WR-33, ~4730)
```rust
// FILE_ATTRIBUTE_REPARSE_POINT bit directly, which covers junctions,
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
... meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT ...
```
Copy into the `is_link_or_reparse` helper (RESEARCH Pattern 2) using `std::os::windows::fs::MetadataExt`.

Other symlink creation: `hooks.rs` (~370) `std::os::windows::fs::symlink_file`, with documented "unprivileged hosts" fallback. Tests with env mutation: use `crate::test_env::{lock_env, EnvVarGuard}` (see `package.rs` tests ~447-476, `config/mod.rs` tests use `test_env_lock()` + `EnvVarGuard::set_all`).

## AuditRecorder strict vs non-strict append (priority 4)

`crates/nono/src/audit.rs` `AuditRecorder`:
- Every public `record_*` method returns `Result<()>` and funnels into one private `append_event`. There is NO separate "strict" and "non-strict" API in core: the strictness is decided by the CALLER (propagate `Err` vs swallow it).
- Private fields: `file: File`, `next_sequence`, `previous_chain`, `leaf_hashes`, `redaction_policy`. Failure injection in-module: construct with a read-only `File` so `write_all` fails (research Wave 0 gap).
- Failure messages: `NonoError::Snapshot("Failed to append audit record: {e}")`.

```rust
pub fn record_capability_decision_with_reject_stage(
    &mut self, entry: AuditEntry, reject_stage: Option<RejectStage>,
) -> Result<()> {
    self.append_event(AuditEventPayload::CapabilityDecision { entry, reject_stage })
}
...
fn append_event(&mut self, event: AuditEventPayload) -> Result<()> {
    ...
    self.file.write_all(&line)
        .and_then(|_| self.file.write_all(b"\n"))
        .and_then(|_| self.file.flush())
        .map_err(|e| NonoError::Snapshot(format!("Failed to append audit record: {e}")))?;
    self.next_sequence = self.next_sequence.saturating_add(1);   // state only advances on success
    ...
}
```

### Non-strict (warn-and-continue) call site to convert: `exec_strategy_windows/supervisor.rs`, `handle_windows_supervisor_message`, closure `emit_to_ledger`
```rust
// Phase 23 D-01 + Discretion #3: ledger emission helper. Recorder errors
// (lock-poison or write-failure) MUST NOT abort the supervisor ... T-23-03 mitigation:
// warn-and-continue shape, not `?` propagation.
let emit_to_ledger =
    |entry: &AuditEntry, request_id: &str, reject_stage: Option<crate::audit_integrity::RejectStage>| {
        if let Some(recorder_mutex) = audit_recorder {
            match recorder_mutex.lock() {
                Ok(mut recorder) => {
                    if let Err(e) = recorder.record_capability_decision_with_reject_stage(entry.clone(), reject_stage) {
                        tracing::warn!(request_id = %request_id, error = %e, "Failed to append ... wire response continues normally");
                    }
                }
                Err(_) => { tracing::warn!(request_id = %request_id, "Audit recorder lock poisoned; skipping ledger emission"); }
            }
        }
    };
```
Plan: keep this closure for the 5 pre-backend deny sites (~2021, 2045, 2077, 2124) and the final emit (~2271) for denials. Add a sibling `emit_to_ledger_strict(...) -> Result<(), String>` (same lock + same call but returns `Err` on both poison and write failure) and call it ONLY on the Approved branch before any `broker_*` / `open_windows_supervisor_path`. On `Err`, flip to `ApprovalDecision::Denied { reason: "audit record could not be written: ..." }`, skip brokering, `tracing::error!` + stderr. Post-approval broker failure appends a compensating `Denied` with `RejectStage::AfterPrompt` (OQ-1: two events).

`audit_recorder` type: `Option<&Arc<Mutex<crate::audit_integrity::AuditRecorder>>>`. Test module mount path: `exec_strategy::supervisor::capability_handler_tests::` (a selector with `exec_strategy_windows::supervisor::tests::` runs 0 tests).

## Exit-code constants and CLI mapping (priority 5)

- `crates/nono-cli/src/main.rs` tail (~246-251): the only process-level mapping. `std::process::exit(2)` for the clap/verification-mismatch branch, `std::process::exit(1)` for any error returned (`render_error_for_operator`). Child exit codes are returned as `Ok(i32)` from `execute_*` and exit via the normal path.
- No named exit-code constants exist for nono itself (0/1/2); `126` via `_exit(126)` in `exec_strategy.rs`; `128+N` signals; `nono-wfp-service` / `windows-net-probe` use 1/2/3/4/42. Research selects **74**.
- There is NO existing analog for a named `FINALIZATION_FAILURE_EXIT_CODE`; use the research shape verbatim:
```rust
const FINALIZATION_FAILURE_EXIT_CODE: i32 = 74;
#[must_use]
const fn exit_code_after_finalization_failure(child_exit_code: i32) -> i32 {
    if child_exit_code == 0 { FINALIZATION_FAILURE_EXIT_CODE } else { child_exit_code }
}
```
Place in `supervised_runtime.rs` (research) so both Unix and Windows call sites can import it; unit test table `(0->74, 1->1, 7->7, 137->137, -1073741819->itself)`.

### Call sites to rewrite (both currently `?`-propagate; failure bubbles to `main` exit 1 and loses the child code)
```rust
// exec_strategy.rs (Unix execute_supervised) ~2138
finalize_supervised_exit(RollbackExitContext { audit_state: audit_state.as_ref(), rollback_state, rollback_status,
    audit_recorder: audit_recorder.map(|v| &**v), audit_snapshot_state, audit_tracked_paths: ..., proxy_handle,
    executable_identity: executable_identity.as_ref(), audit_signer, redaction_policy: finalize_redaction_policy,
    started, ended: &ended, command, exit_code, silent, rollback_prompt_disabled })?;   // <- replace `?`

// exec_strategy_windows/mod.rs ~1226 : same call, then
tracing::debug!("Windows supervised execution finished cleanly (session: {}, transport: {}, exit_code: {})", ...);
Ok(exit_code)
```
Replace `?` with `match`: `Err(err)` -> `output::print_session_finalization_failure(&err, exit_code, reported)` and continue with `reported = exit_code_after_finalization_failure(exit_code)`; return `Ok(reported)`. Post-finalize work (Unix diagnostics, after-hooks, proxy drop) must still run. Callee: `rollback_runtime.rs::finalize_supervised_exit(ctx: RollbackExitContext<'_>) -> Result<()>` (~562).

### Stderr-line analog (`crates/nono-cli/src/output.rs`)
`print_attestation_downgrade_banner(...)` (~146) and `print_*` functions taking `silent: bool`. The finalization line must print even when `silent` (loud per D-08/D-09); do NOT gate it on `silent` unlike the banners.

### #1804 site: `exec_strategy.rs::offer_profile_save_for_child` (~191) and its `?` call in `execute_supervised` (~2303-2321). Add `preserve_child_exit_after_profile_save(result, child_exit)` and `output::print_profile_save_failure` (names from upstream per research).

## Serde golden-vector and snapshot-style tests (priority 6)

### In-module golden test (`crates/nono/src/audit.rs`, `mod tests`)
```rust
/// Golden vectors shared with the Python port in nono-py/tests/test_audit.py ...
/// If this test fails, the wire format diverged ... fix the divergence, never the vector.
#[test]
fn rust_compatibility_golden_vectors() {
    let meta = sample_metadata("20260421-200000-11111");
    assert_eq!(compute_session_digest(&meta).unwrap().to_string(), "3a1ed53d...");
    ...
    let proof = build_inclusion_proof(&leaves, 2).unwrap();
    assert_eq!(serde_json::to_string(&proof).unwrap(), concat!(r#"{"leaf_index":2,"leaf_count":5,"#, ... ));
}
```
Copy the `concat!(r#"..."#)` literal style. This pins digest/chain/proof, NOT per-variant payload JSON (the gap INTEG-05 fills).

### Partial per-variant tests to extend (`audit.rs`)
`policy_override_applied_serializes_with_type_tag` (contains-based assertions, weak), `policy_override_applied_zt_audit_hash_absent_when_none` (skip_serializing_if), `policy_override_applied_round_trips`:
```rust
let json = serde_json::to_string(&original).unwrap();
let deserialized: AuditEventPayload = serde_json::from_str(&json).unwrap();
let json2 = serde_json::to_string(&deserialized).unwrap();
assert_eq!(json, json2, "round-trip serialization must produce identical JSON");
```
Golden vectors should assert full-string equality (not `contains`), minimal plus fully-populated per variant, plus this round-trip.

### Exhaustive-match variant guard (`crates/nono/src/undo/types.rs`, `assert_all_variants_covered` + test)
```rust
#[cfg_attr(not(test), allow(dead_code))]
fn assert_all_variants_covered(category: &NetworkAuditDenialCategory) {
    match category {
        NetworkAuditDenialCategory::AuthenticationFailed
        | NetworkAuditDenialCategory::EndpointPolicy
        | ... => {}
    }
}
// test:
assert_eq!(NetworkAuditDenialCategory::ALL.len(), 10, "ALL must list every variant ... update both ALL and assert_all_variants_covered together");
for category in NetworkAuditDenialCategory::ALL { assert_all_variants_covered(category); }
```
Copy for `payload_tag(&AuditEventPayload) -> &'static str` (no wildcard arm; the doc comment in types.rs records the live-verified E0004 counterexample, include the same note). Pair with a count constant (8 variants: SessionStarted, SessionEnded, CapabilityDecision, UrlOpen, Network, SandboxRuntime, CommandPolicy, PolicyOverrideApplied) compared to the vector table length.

### File-fixture golden pattern (`crates/nono/tests/sigstore_golden.rs`)
```rust
#![allow(clippy::unwrap_used)]
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sigstore-golden").join(name)
}
fn read_str(name: &str) -> String { std::fs::read_to_string(fixture(name)).unwrap() }
```
Header doc states D-20 characterization and a `SOURCE` file in the fixture dir. If vectors go to files, use `tests/fixtures/audit-golden/` with a `SOURCE`. In-module is the research recommendation (private `AuditRecorder` fields, deprecated `CapabilityRequest.path` need `#[allow(deprecated)]`).

## Phase 122 doc formats to reuse (priority 7)

### Disposition table (`.planning/phases/122-.../122-NETH05-DISPOSITIONS.md`)
Header paragraph: "Format follows 121-UPST13-DISPOSITION.md. Evidence is symbol-level (re-located by symbol on <date>, not by line number). 'D-04 note' records whether the delivering tests were observed red before the change; the exceptions are tests that characterize behaviour the fork already has."
Columns: `| PR | Disposition | Delivered by | Evidence | D-04 note |`
- Dispositions used: `ABSORB`, `ABSORB (hard error)`, `ABSORB (adapted)`, `ADAPTED`, `ALREADY PRESENT`, `ALREADY SAFE`, `SKIP`, `SKIP (MEDIUM confidence)`, `DEFER`.
- "Delivered by" = plan + `<sha> red, <sha> green` commit pairs, or "none (decision)".
- Evidence cites crate path + symbol + test names; D-04 note flags "D-04 exception: green by design" rows.
- Trailing `## Follow-ups` list.
Phase 123 pre-decided rows: #1703 SKIP (T-36.5-01 stale-draft mitigation), #1508 ALREADY SAFE, #1801 ALREADY PRESENT, #1692 ABSORB env half / hostname half SKIP (D-03), #1804 ABSORB split (tty-probe DEFER), #1596/#1603/#2010/#1862/#1493/#1536/#1571/#1819/#1749 ADAPT, others ABSORB.

### Perturbation evidence (`.planning/phases/122-.../122-PERTURBATION-EVIDENCE.md`)
Structure:
```
# Phase 122 Perturbation Evidence
## Protocol
- Preflight: `git status --porcelain crates/` printed nothing before every row.
- One scratch edit in one file per row, located by symbol. Tests run, red names captured with the `running N tests` count, then `git checkout -- <that file>`, then `git status --porcelain crates/` re-checked.
- Every row ends "restored" ... No perturbation was committed.
- Test names containing an advisory-id prefix are written here as `<pfx>_...` (public-repo rule).
## <ID> (<files>)
### Pre-change RED proof      <- selector, N tests run, named RED vs green-characterization
| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `fn`: check deleted (only) | 1 red of 6 run: mod::tests::name | restored |
## Suite gaps found and closed (blocker rule)   <- rows that turned nothing red -> add gap test, commit alone, redo row
## End state   <- `git status --porcelain crates/` printed nothing
```
Mirror this per-requirement (INTEG-01..06). Row 0-red-of-N = suite gap, not a pass.

## Pattern Assignments (per file / class)

### `crates/nono-cli/src/package.rs` (validator + choke point, request-response)
**Analog:** itself (`parse_package_ref`, `validate_package_component`, `package_install_dir`).
- Imports pattern: file already uses `NonoError`, `Result`, `PathBuf`; add `std::path::{Component, Path}` and `nono::try_canonicalize` (check re-export in `crates/nono/src/lib.rs`).
- Grammar (D-04): after charset check, reject `""`, `.`/`..`, leading `.`, trailing `.` or ` `, reserved device names compared on the stem before the first `.`, case-insensitive (CON PRN AUX NUL COM1-9 LPT1-9). Note a space is already rejected by the char-set; keep an explicit message for it anyway.
- Containment: `package_install_dir` runs grammar on both components, then RESEARCH Pattern 1 (`strip_prefix(store)` then exactly two `Component::Normal`, then canonical compare). `package_install_dir_for_removal` skips Windows-name rules but keeps structural proof (D-06).
- Test layout analog: `package::tests` (~414), `rejects_invalid_package_ref` uses `parse_package_ref("broken").expect_err("must fail")` and `err.to_string().contains(...)`. Env-sensitive tests use `lock_env()` + `EnvVarGuard::set_all(&[("APPDATA"|"XDG_CONFIG_HOME", tmp...)])`.
- Callers that bypass `parse_package_ref` (must go through the choke point): `package_cmd.rs::run_update` (struct literal from lockfile key), `policy.rs` (~1488), `command_runtime.rs` (~152), `profile_runtime.rs` (~134), `package_cmd.rs` `.staging` join (~892), `package::profile_link_path`.

### `crates/nono-cli/src/state_paths.rs` + two replaced `calculate_dir_size` copies (batch)
**Analog (code being replaced), identical in `audit_session.rs` and `rollback_session.rs`:**
```rust
fn calculate_dir_size(dir: &Path) -> u64 {
    WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}
```
Target (RESEARCH Pattern 3): `WalkDir::new(dir).follow_links(false)`; `Err(e)` -> `unreadable += 1` (+ `debug!`); skip reparse dirs with `skip_current_dir()`; use `entry.file_type().is_file()`; `bytes = bytes.saturating_add(len)` (CLAUDE.md arithmetic rule).
- Existing test to adapt: `rollback_session::tests::calculate_dir_size_works` (two files 5+6 bytes = 11; tempdir + `fs::write`). Keep as characterization of `DirSize.bytes`.
- `SessionInfo.disk_size: u64` consumers listed in RESEARCH INTEG-02 (audit_commands 295/366, rollback_commands many literals, rollback_runtime 124-153): add the unreadable count field and update every struct literal.

### `crates/nono/src/undo/snapshot.rs` + `link.rs` + `types.rs` (file-I/O)
**Analog:** `snapshot.rs` itself. Walk site pattern to replace (4 places: `collect_atomic_temp_files` ~397, `walk_and_store` ~765, `walk_current` ~837, plus cleanup reuse):
```rust
for entry in WalkDir::new(tracked)
    .follow_links(false)
    .into_iter()
    .filter_entry(|e| !exclusion.is_excluded(e.path()))
    .filter_map(|e| e.ok())
{
    entries_visited = entries_visited.saturating_add(1);
    self.check_budget(entries_visited, total_bytes)?;
    let path = entry.path();
    if !path.is_file() { continue; }          // <-- follows links; replace with entry.file_type()/metadata() + is_link_or_reparse
    if let Ok(meta) = fs::metadata(path) { ... budget pre-check ... }   // <-- follows; use entry.metadata()
    ... self.hash_and_store_file(path) ...
}
```
Also root-level `tracked.exists()` / `tracked.is_file()` (~390, ~727/733, ~825) follow; vet root with `fs::symlink_metadata` before `WalkDir::new` (walkdir follows a link ROOT). `fs::symlink_metadata` is already used in this file (~631, ~676): copy that call style.
- Warn style for unreadable: `tracing::warn!("Skipping unreadable file {}: {}", tracked.display(), e);`
- New manifest field: `#[serde(default)]` on `SnapshotManifest.links` (construction sites snapshot.rs ~144, 171, 1616, 1652; types.rs ~722 test).
- `crates/nono-cli/src/rollback_preflight.rs`: mirror walks at ~112 (`if entry.path().is_file() { file_count += 1 }`) and ~228; root tests `!tracked.exists() || tracked.is_file()` (~108, ~148); `path.is_dir()` in `detect_heavy_dirs`. Same helper; test names proposed in RESEARCH.

### `crates/nono-cli/src/hook_runtime*.rs`, `profile::expand_vars` (#1749, transform)
**Analog:** `profile/mod.rs::expand_vars(path: &str, workdir: &Path) -> Result<PathBuf>`: calls `config::validated_home()` (env-trusting: `resolve_home_env` + `is_absolute` only) then substitutes `~`, `$HOME`, `$WORKDIR`, `$TMPDIR`. For D-15 add `expand_vars_with_home(path, workdir, home)`; hooks pass `config::nono_home_dir()` (`dirs::home_dir()`, registry-backed on Windows; honors only `NONO_TEST_HOME`, which must be absolute: `EnvVarValidation` on violation). Hook call sites already do `validate_hook_script(&hook.script)` / `validate_hook_script_windows(&hook.script)` (hook_runtime.rs ~83/148, hook_runtime_windows.rs ~100/167) with no expansion; insert expansion before them, and the post-expansion absolute-path requirement makes a leftover `%X%` fail closed.
- Test env pattern: `nono_home_dir_returns_override_when_set` in `config/mod.rs` (`test_env_lock().lock().expect("env lock")`, `EnvVarGuard::set_all(&[("NONO_TEST_HOME", abs)])`, `#[cfg(target_os = "windows")] let abs = r"C:\..."`).

### `env_sanitization.rs` (#1692 env half, transform)
**Analog (to extend):**
```rust
fn matches_env_var_patterns(key: &str, patterns: &[String]) -> bool {
    for pattern in patterns {
        if let Some(prefix) = pattern.strip_suffix('*') {
            if prefix.contains('*') { continue; }
            if key.starts_with(prefix) { return true; }
        } else if !pattern.contains('*') && key == *pattern { return true; }
    }
    false
}
pub(crate) fn validate_env_var_patterns(patterns: &[String], field_name: &str) -> Option<String> {
    for pattern in patterns {
        if pattern.contains('*') && !pattern.ends_with('*') {
            return Some(format!("Invalid {} pattern '{}': '*' is only valid as a trailing suffix", field_name, pattern));
        }
        ...
```
Malformed-pattern behaviour: `validate_env_var_patterns` returns `Some(message)` naming field and pattern; callers turn it into a fatal error (D-02). Keep that contract when moving to `nono::env_glob`. Callers: exec_strategy.rs ~593/602/811/818, windows/launch.rs ~832/837, profile_runtime.rs ~1188/1202, `cli.rs::parse_env_filter_pattern` (~139). Pass `cfg!(windows)` for case-insensitive.

### `crates/nono/src/scrub.rs` / `audit.rs::ScrubPolicyDiff` (#1917)
**Analog:** `ScrubPolicy.sensitive_env_vars`, `add_env_var`, `diff_from_secure_default()` (used in `record_session_started` as `.diff_from_secure_default().into_option()`). Patterns reported inside `added_env_vars`, so `ScrubPolicyDiff` wire shape is UNCHANGED (INTEG-05 vectors unaffected).

### `profile/mod.rs` cluster (#1536/#1571/#1702/#1533/#1607/#1931)
**Analogs inside the same file (all modify-in-place):** `resolve_extends`, `ResolvedBase`, `load_base_profile_raw`, `load_from_file`, `user_profile_draft_dir` (~4182), `merge_profiles` env_credentials arm (~3965, `extend` only), `validate_oauth2_auth` (~1340), `validate_credential_key` (~1113), `nono::keystore::is_keyring_uri` / `validate_keyring_uri` (keystore.rs ~662/685). Error type: `NonoError::ProfileInheritance(String)` for D-13. Canonical-path root check: compare `std::fs::canonicalize` results with `Path::starts_with` (Windows returns `\\?\` prefixed paths; canonicalize BOTH sides).

## Shared Patterns

### Fail closed with entry named (D-02)
Apply to: pack grammar, env-glob, `extends` roots, hook path expansion, retention.
All errors format `"invalid <label> '<value>': <rule>"` (see `validate_package_component`), never silently fall back; no `unwrap_or_default()` on security config (CLAUDE.md footgun 2).

### Path containment
Apply to: package.rs, snapshot walk, profile `extends`, preflight.
`Path::starts_with` on canonicalized paths via `nono::try_canonicalize`; structural `Component` matching for pre-join proofs. Never `str::starts_with`.

### Test discipline (D-01)
Apply to: every new test.
- RED before change; selector must run >= 1 test (`cargo test -p nono-sandbox-cli --bin nono <module>::tests::<name>` / `cargo test -p nono-sandbox --lib <module>::tests::<name>`; verify with `-- --list`).
- Test modules in this repo: `#[cfg(test)] #[allow(clippy::unwrap_used)] mod tests { use super::*; ... }` (see `audit_session.rs` ~352; tests in `package.rs` use `.expect(...)`/`unwrap_or_else(|err| panic!(...))`).
- Fixture creation must fail the test, not skip (project empty-pass lesson), unlike the existing `try_create_*` helpers.
- Env mutation: `lock_env()` + `EnvVarGuard::set_all` (save/restore).
- Cfg-gated Unix code: cross clippy on linux-gnu (`cross`) and apple-darwin (`cargo-zigbuild`, `SDKROOT` unset) per CLAUDE.md; `make` is not installed on this host, use cargo commands.

### Lints
`-D warnings -D clippy::unwrap_used`; `.expect()` only in `#[cfg(test)]` modules with `#[allow(clippy::unwrap_used)]` (package.rs tests use `.expect` directly; mirror whichever the target module already does). Saturating/checked arithmetic for sizes.

## No Analog Found

| File / Symbol | Role | Data Flow | Reason |
|---|---|---|---|
| `FINALIZATION_FAILURE_EXIT_CODE` + `exit_code_after_finalization_failure` | utility | transform | No named exit-code constant or code-downgrade mapper exists; use the research snippet (shape from upstream #1596, value 74) |
| `crates/nono-cli/tests/finalization_exit.rs` | test | request-response | No integration test injects an audit-write failure; research says prefer in-process mutex-poison / read-only-`File` recorder unit tests and keep the integration test to the exit-code mapping via a test-support child |
| Strict capability-decision ledger append on Unix | n/a | n/a | Unix `handle_supervisor_message` records no decisions; deferred to Phase 125 (OQ-2) |
| Core-level shared Windows junction test helper | test util | n/a | Only private copies in `crates/nono/src/sandbox/windows.rs` tests; Wave 0 must create one |

## Metadata

**Analog search scope:** `crates/nono/src` (audit, error, path, undo, sandbox/windows), `crates/nono/tests`, `crates/nono-cli/src` (package*, state_paths, audit_session, rollback_*, exec_strategy*, output, config, profile, env_sanitization, agent_daemon/launch), `.planning/phases/122-*`.
**Files scanned:** ~30 (targeted reads and symbol greps).
**Pattern extraction date:** 2026-10-17
