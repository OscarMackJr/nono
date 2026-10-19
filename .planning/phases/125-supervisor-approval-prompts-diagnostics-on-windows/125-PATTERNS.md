# Phase 125: Supervisor Approval, Prompts, Diagnostics on Windows - Pattern Map

**Mapped:** 2026-10-19
**Files analyzed:** 27 new/modified (+ 3 doc skeletons)
**Analogs found:** 25 / 27 (2 partial, no exact: console trait seam, OutputGate)

All paths are relative to `C:\Users\OMack\nono`. Line numbers were read on 2026-10-19; re-locate by symbol before editing (P112 lesson). Excerpts are short on purpose; the existing file is the source of truth.

## File Classification

| New/Modified File | Role | Data Flow | Closest Analog | Match |
|---|---|---|---|---|
| `crates/nono-cli/src/terminal_prompt.rs` (NEW; trait, generic algo, Win/Unix impl, FakeConsole, OutputGate, scan test) | utility/guard | request-response (blocking I/O) | Win guard: `exec_identity_windows.rs:217-239` + `hook_runtime_windows.rs:376-385` (SAFETY style); Unix: `profile_save_runtime.rs:~520-560` (REPLACE, fail-open); header: `dynamic_tokens.rs:1-16` | role-match |
| `crates/nono-cli/src/request_ids.rs` (NEW) | utility | CRUD (set) | `exec_strategy.rs:3820-3847` (logic to extract) | exact (extract) |
| `crates/nono-cli/src/terminal_approval.rs` | service | request-response | itself (`:50-85`) | self |
| `output.rs` (`prompt_cwd_sharing`), `rollback_ui.rs`, `learn_runtime.rs`, `profile_save_runtime.rs`, `profile_cmd.rs` | consent sites | request-response | `terminal_approval.rs` (explicit y/yes) | role-match |
| `exec_strategy_windows/supervisor.rs` (replay cap, `start_logging` gate, polling pump) | service | event-driven/streaming | `exec_strategy.rs:3820-3847` (cap); self for echo | role-match |
| `exec_strategy.rs`, `exec_strategy/supervisor_linux.rs`, `pty_proxy.rs`, `startup_prompt.rs` (Unix relay, #1254/#1527, #2047) | service | streaming | self + upstream commits 46db3ffb/1baf56af/01f7feea | role-match |
| `open_url_runtime.rs` (`url-{pid}` -> random) | service | request-response | `nono/src/supervisor/aipc_sdk.rs:330` | exact |
| `crates/nono/src/supervisor/aipc_sdk.rs` (`generate_request_id` pub, cross-platform) | utility | transform | itself | self |
| `query_ext.rs` (`is_sensitive_root`, `SensitiveRoots`, shell-safe host, AllowAll arm, `scan_covering` arm) | utility | transform | itself `:705-760`, `protected_paths.rs` | role-match |
| `protected_paths.rs` (#1941 primitive port) | utility | transform | `overlapping_protected_root` (`:~110`, cfg(not(windows))) | role-match |
| `nono/src/sandbox/windows.rs:~2619,~2639,~4685` (hint text + `is_filesystem_root`) | model/error text | transform | itself | self |
| `nono/src/capability.rs`, `query.rs`, `lib.rs` (`scan_covering`, `CoveringCapabilities`) | model | transform | upstream 26c27d7f; CLI scoring loop `query_ext.rs:~140-170` | role-match |
| `why_runtime.rs`, `sandbox_state.rs`, `execution_runtime.rs`, `cli.rs` (`WhyArgs`) | service/config | request-response | `why_runtime.rs:29-46`, `sandbox_state.rs:~46` | role-match |
| `diagnostic/formatter.rs` (#1816, #1941, O3) | formatter | transform | itself | self |
| `main.rs` (mod registration) | config | - | `main.rs:35-39,88` | exact |
| Tests: mirror/scan tests in `terminal_prompt.rs`, `request_ids.rs`, `query_ext.rs` | test | batch (tree walk) | `exec_strategy_windows/layer_registry.rs:1369-1425`, `cfg_test_regions.rs:976` | exact |
| `125-APPR-DISPOSITIONS.md`, `125-PERTURBATION-EVIDENCE.md`, `125-HUMAN-UAT.md` | docs | - | `122-NETH05-DISPOSITIONS.md`, `124-PERTURBATION-EVIDENCE.md` | exact |

## Pattern Assignments

### `terminal_prompt.rs` - module header (reconciliation note)

**Analog:** `crates/nono-cli/src/dynamic_tokens.rs:1-16`. Copy the shape: summary line with phase/requirement id, `Ported from upstream <sha> (#NNNN)`, why the module is fork-owned, then a bold `**MANDATORY ... reconciliation note (D-..):**` paragraph saying what a future upstream absorb must do (adopt this module or replace and delete; never grow a second copy).

```rust
//! Dynamic token expansion for profile filesystem path lists (PROF-02b, Phase 110 Plan 02).
//!
//! Ported from upstream `d4927f95` (#1298) ...
//! **MANDATORY v3.7 reconciliation note (D-02):** ... fork-owned, standalone copy ...
//! MUST reconcile this early-arriving copy ... rather than silently introducing a second,
//! divergent copy
```
For this module cite upstream `99d08cb2` (#1863), `CONSENT_INPUT_DELAY = 1s`, and note the fork-added Windows impl, the trait seam and `OutputGate`.

### `terminal_prompt.rs` - Windows console guard (safe wrapper, SAFETY, RAII restore)

**Analog (RAII Drop + SAFETY on every unsafe):** `crates/nono-cli/src/exec_identity_windows.rs:217-239`

```rust
struct WinTrustCloseGuard { wtd: *mut WINTRUST_DATA }
impl Drop for WinTrustCloseGuard {
    fn drop(&mut self) {
        // SAFETY: `self.wtd` points to the same stack-allocated WINTRUST_DATA ...
        // Errors from the close call are best-effort (we are in Drop and cannot propagate)
        unsafe { ... }
    }
}
```
**Analog (inline SAFETY inside the unsafe block, GetLastError in error):** `hook_runtime_windows.rs:375-385`

```rust
let job = unsafe {
    // SAFETY: CreateJobObjectW with null SA and null name creates an anonymous job object ...
    CreateJobObjectW(std::ptr::null(), std::ptr::null())
};
if job.is_null() {
    return Err(NonoError::CommandExecution(std::io::Error::other(format!(
        "CreateJobObjectW failed (GetLastError={})", unsafe { GetLastError() }))));
}
```
**Import style:** `pty_proxy_windows.rs:1-8` (`use windows_sys::Win32::System::Console::{...}`; features `Win32_System_Console`/`Foundation` already enabled, no Cargo change).

**Copy:** RESEARCH.md "Windows console guard" example (`OpenOptions::new().read(true).write(true).open(r"\\.\CONIN$")`, `GetConsoleMode` -> `SetConsoleMode(forced)` -> save, `FlushConsoleInputBuffer`, restore in `Drop`). Differences from `WinTrustCloseGuard`: Drop restoring console mode is also best-effort, but `arm()` and `discard_pending_input()` MUST return `Err` (D-02); every error maps to `NonoError`, never `unwrap/expect`. Keep the Windows denial wording `"No console available for interactive approval"` (existing test `terminal_approval.rs::tests::windows_no_console_denies_gracefully`).

**Fail-open anti-analog (REPLACE, do not reuse):** `profile_save_runtime.rs:~520-560` `PromptTerminalGuard`: `let _ = tcflush(..)` and every failure returns a no-op guard. Keep only `configure_prompt_termios` (`:~560-595`, flag set identical to upstream `configure_line_input`); move it into `terminal_prompt.rs` and update the test import at `exec_strategy.rs:~5064`.

### `terminal_prompt.rs` - Unix guard (port)

**Analog:** upstream `99d08cb2` `read_consent_line_from` (excerpt in RESEARCH.md "Upstream Unix body"). Sequence: `tcgetattr` -> `TermiosRestoreGuard{tty,saved}` (Drop -> `tcsetattr(TCSANOW)`) -> `tcsetattr(prompt)` -> notice -> `sleep(delay)` -> `tcflush(TCIFLUSH)` (propagate) -> prompt -> `read_line`. Every step `?`. Port the `openpty` test `consent_reader_discards_early_input_and_accepts_fresh_response` (runs under `cross test` only).

### `terminal_prompt.rs` - trait seam + FakeConsole (D-10)

**Analog:** none exact in the fork (no console trait seam exists). Use RESEARCH.md "Pattern 1" (`trait PromptConsole { arm; write_str; discard_pending_input; read_line }` + generic `run_consent_prompt(c, prompt, delay, sleep)`). FakeConsole records an event `Vec<&'static str>` (`arm, notice, sleep, flush, prompt, read, restore`) and models a queued input buffer drained by `discard_pending_input`. Injected `sleep: &dyn Fn(Duration)` keeps tests instant. RED test for success criterion 1: queue `"y\r\n"` before `arm`, assert the read returns the fresh line and the event order is pinned. Perturbation: swap flush/sleep, or `?` -> `let _ =` on flush.

### `terminal_prompt.rs` - test env + process-global lock

**Analog:** `crates/nono-cli/src/test_env.rs:12-62` (`lock_env()` poison-tolerant lock; `EnvVarGuard::set_all(&[(key, val)])` restores originals on Drop, reverse order). Use it only if a test must touch env; prefer injected roots (D-33). The lock-poison tolerance idiom to copy for `PROMPT_LOCK`:

```rust
match ENV_LOCK.lock() { Ok(g) => g, Err(poisoned) => poisoned.into_inner() }
```

### Whole-tree source-scan tests (D-06 consent, D-12b request-id mirror, D-18 suggestion sites)

**Analog:** `exec_strategy_windows/layer_registry.rs:1369-1425`

```rust
const DAEMON_GATE_SRC: &str = include_str!("../agent_daemon/launch.rs");
...
let scan = crate::cfg_test_regions::scan_production(DAEMON_GATE_SRC);
scan.assert_split_is_correct("agent_daemon/launch.rs");
let code: Vec<&str> = scan.lines.iter().map(|(_, l)| l.as_str()).collect();
```
API (`cfg_test_regions.rs:757-850,976`): `pub fn scan_production(src:&str)->ProductionScan`; fields `lines: Vec<(usize,String)>`, `skipped_regions`, `unclosed_regions`; `assert_split_is_correct(label)`. Comments and `#[cfg(test)]` regions are already stripped.

**Deviation for D-06/D-18 (tree walk, not a hand list):** the analog `include_str!`s ONE named file, which RESEARCH calls blind by construction. Walk `Path::new(env!("CARGO_MANIFEST_DIR")).join("src")` recursively (`walkdir = "2"` is a nono-cli dependency; precedent `rollback_preflight.rs:256` `walkdir::DirEntry`), read each `.rs` as bytes -> `String::from_utf8`, normalize `\r\n`, call `scan_production`, and check needles on `scan.lines`. Allowlists (`STDIN_ALLOW`, `READ_LINE_EXEMPT`, `TTY_WRITE_ALLOW`, `SUGGESTION_SITES`) carry a one-line justification per entry and a reverse check that each allowlisted file still contains its token (so lists cannot rot). Always call `assert_split_is_correct` per file. Always write source files in binary mode (CRLF breaks line scans on this host).
Perturbation: add `let _ = std::io::stdin().read_line(&mut s);` to an unlisted file; the test must name that file.

### `request_ids.rs` + both dispatchers (APPR-02)

**Analog (logic to extract verbatim, Unix):** `exec_strategy.rs:3820-3847`

```rust
let replay_denial_reason = if seen_request_ids.contains(&request.request_id) {
    Some("Duplicate request_id rejected (replay detected)")
} else if seen_request_ids.len() >= MAX_TRACKED_REQUEST_IDS {
    Some("Request replay cache is full; refusing request")
} else { None };
if let Some(reason) = replay_denial_reason { record_denial(..PolicyBlocked..); /* send Denied */ return ...; }
seen_request_ids.insert(request.request_id.clone());   // NOT inserted at cap
```
Target shape: `pub(crate) const MAX_TRACKED_REQUEST_IDS: usize = 4096; pub(crate) fn check_and_record(seen:&mut HashSet<String>, id:&str)->Result<(),&'static str>`.

**Windows call site to rewrite:** `exec_strategy_windows/supervisor.rs:~2071-2088` (`if seen_request_ids.contains(..) { Denied dup; audit_entry_with_redacted_token(..); emit_to_ledger(&entry,&request.request_id,None); audit_log.push(entry); return sock.send_response(..)} seen_request_ids.insert(..)` then the token check at `:~2092`). Keep the audit entry + ledger emit for both dup and cap-full (ledger denial shape is warn-and-continue; 123 D-07). Keep insert-before-token-check ordering (D-29), documented in a comment. Unix call sites: `:3127`/`:3475` set creation, `:3820` use; delete the private const at `:173`.
**Mirror test:** `scan_production` over `exec_strategy.rs` and `exec_strategy_windows/supervisor.rs`; neither may contain `seen_request_ids.contains(` or `const MAX_TRACKED_REQUEST_IDS`. Module registered ungated in `main.rs` (cfg-aliased `exec_strategy` at `main.rs:35-39` cannot share a private const).

### Request-id generators (D-12a/c)

**Analog:** `crates/nono/src/supervisor/aipc_sdk.rs:~327-341`

```rust
#[cfg(target_os = "windows")]
fn generate_request_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| NonoError::SandboxInit(format!("getrandom for request_id failed: {e}")))?;
    let mut out = String::with_capacity(32);
    for byte in bytes { out.push_str(&format!("{byte:02x}")); }
    Ok(out)
}
```
Change: drop the cfg, make `pub`, re-export via `nono::supervisor`; `open_url_runtime.rs:~31` uses `format!("url-{id}")`. `getrandom` is not a nono-cli Unix dep, hence the core export. `exec_strategy.rs:~4383` `unique_request_id` (linux-only; `AtomicU64::fetch_add(Relaxed)` + nanos) gets an N-thread x M-call HashSet-size test (cross only). Characterization (RED exception); perturbation: constant id.

### `query_ext.rs` guard (`is_sensitive_root`, `suggested_flag_parts`)

**Analog (site to change):** `query_ext.rs:717-744` (guards only `parent == Path::new("/")`)

```rust
let target = if path.exists() || path.is_dir() || path.parent().is_none() { path.to_path_buf() }
 else if let Some(parent) = path.parent() {
    if parent == Path::new("/") { path.to_path_buf() } else { parent.to_path_buf() }
 } else { path.to_path_buf() };
```
Replace the `/` check with `is_over_broad_parent(parent, &roots, unresolved)`; when it fires the target stays the exact path and the flag must be the `-file` variant (flag is computed from `path.is_file()` which is false for a missing file, so recompute the flag after deciding). Pure fn over injected `SensitiveRoots` (RESEARCH "Guard predicate shape"). Production wrapper builds roots as an additive union (D-17/D-33): `dirs::home_dir()`, `config::validated_home()` (`config/mod.rs:42`), `config::nono_home_dir()` (`:130`), `dirs::config_dir()/data_local_dir()`, `profile::resolve_user_config_dir()`; empty -> true for every parent. Component comparison only; Windows `eq_ignore_ascii_case` on `Normal` components.
**Verbatim strip:** reuse `query_ext::strip_verbatim_prefix` (`:~752`, cfg-split; non-Windows is identity) and `protected_paths::normalize_for_compare`/`resolve_path` (`:~160-190`). Apply to BOTH sides.
**Placement trap:** guard must be in the UNGATED part of `query_ext.rs`; `suggested_flag_for_remediation`/`_existing_target` (`:~655-680`) are `cfg(not(windows))` (Pitfall 8).
**Tests (RED, injected roots, no env mutation):** `C:\x.txt` -> exact (not `C:\`); `<home>\newfile` -> exact; `C:\Users\x` -> exact; plus UNC share, AppData, protected-root parent/child, nested project dir still widens, unresolved -> exact. Do not depend on the 9 baseline-failing `config::tests`.

### Domain suggestions (D-20/D-34)

Sites `query_ext.rs:~267` (`--allow-domain {domain}`), `~349` (`https://{domain}{path}`), `~397`. Add `is_shell_safe_hostname` (upstream 1678d8fc alphabet: `[A-Za-z0-9.\-_*]`, non-empty) in `query_ext.rs` (formatter is Unix-only), and a stricter path-suffix check at `~349` (only `[A-Za-z0-9/._~-]`, else bare domain or no suggestion). `~402` AllowAll arm: port #1751 `!allowed.is_empty() || !denied.is_empty()` branch.

### Windows `start_logging` echo / OutputGate and polling pump (D-14/D-31)

**Analog (existing, to modify):** `exec_strategy_windows/supervisor.rs:~740-900` `start_logging`: detached `std::thread` drains `source_handle` in 4096-byte chunks, writes the session log FIRST (`~845`, load-bearing, keep), then `console_stdout` echo (`~854-857`, route through `OutputGate::write_child_output`), then attach-pipe forward (untouched). Stdin pump: `start_interactive_pipe_io` `~1062-1114` (blocking `stdin.read`, BrokerLaunchNoPty interactive shell only) -> polling loop with "parked" handshake per RESEARCH Q9. Gate design (static `Mutex<GateState{prompt_active, held, dropped, last_byte_nl}>`, `MAX_HELD = 64 KiB`, write-while-holding-lock when inactive) is in RESEARCH Q9; no existing analog, tests use a `Vec<u8>` sink. Scan test: `start_logging` production lines contain no raw `stdout.write_all`.

### Unix PTY handoff (#1254/#1527 ADAPTED, D-13/D-28)

**Fork anchors** (read, do not re-read): `pty_proxy.rs:~812` `pause_terminal_for_prompt` (only caller `startup_prompt.rs:47`), dangling `resume_terminal_after_prompt` doc link `:811`, `reenter_screen_for_resume :527`, `proxy_master_to_client(&mut self)->bool :696` (`#[must_use]`, so `let _ =`), no-arg `leave_attach_screen() :1607`; run loops `exec_strategy.rs:3116` (non-Linux) / `:3453` (Linux), approval calls `:3894`, `:3946`, `supervisor_linux.rs:568`. Source diffs: `git show 46db3ffb`, `git show 1baf56af`. Skip `prepare_parent_output_area` (DEFER, dep f782ddcd). Add `#[allow(clippy::too_many_arguments)]` where upstream does. Both cross clippy gates required.

### Core `windows.rs` hint sites (D-27)

Edit in place at `crates/nono/src/sandbox/windows.rs:~2619,~2639` (`NonoError::UnsupportedPlatform` text with `--allow {parent}`) and the assertion at `~4685`. Add a policy-free `is_filesystem_root(&Path)` (components == `{Prefix,RootDir}` | `{Prefix}` | `{RootDir}`). Root parent -> `--read-file <exe>`; else `--read <parent>`. Record the core error-string change in the summary.

### `profile_save_runtime::confirm` / learn / default_yes (D-09/D-24)

Delete `default_yes` from `confirm` (`profile_save_runtime.rs:~220`), `promote_confirm` (`profile_cmd.rs:417-440`, delete the dead Windows branch D-36), and the `(prompt_text, default_yes)` tuple at `learn_runtime.rs:~207-223`. Update `[Y/n]` literals at `profile_save_runtime.rs:~110` and `learn_runtime.rs:~215`. Callers passing `false`: `learn_runtime.rs:~271`, `profile_cmd.rs:~558,566`. `prompt_read_line` (`profile_save_runtime.rs:~474`) becomes a wrapper over the helper (consent entry vs no-delay text entry for profile names).

### `why` bundle (#1554/#1556/#1638/#1751)

- #1554: `why_runtime.rs:29-46` replace `Err(_) => return Ok(raw)` and `if let Ok(..)` with `?` (RED: unknown `network_profile` -> `Err`).
- #1556: `sandbox_state.rs` add `deny_paths: Vec<String>` with the same serde attribute style as the existing `bypass_protection_paths` field; analog plumbing `sandbox_prepare.rs:~643,764` `prepared.deny_paths`.
- #1638: `CapabilitySet::scan_covering` / `CoveringCapabilities<'a>` (core); CLI union arm `#[cfg(not(windows))]` (D-25). Gate: `cargo test --workspace --all-targets --no-fail-fast` (bindings/c adds no variants).
- Diffs: `git show cdf02fc9 663ee004 26c27d7f daf8dd94`.

### Disposition and evidence docs

**Dispositions analog:** `.planning/phases/122-network-filter-credential-route-hardening/122-NETH05-DISPOSITIONS.md`. Table columns: `| PR | Disposition | Delivered by | Evidence | D-04 note |`; evidence is symbol-level and says "re-located by symbol on <date>"; ALREADY SAFE/ALREADY PRESENT rows name the characterization test and state "D-04 exception: green by design", plus a `## Follow-ups` section. Phase 125 uses ABSORB / ADAPTED / ALREADY PRESENT / ALREADY SAFE / SKIP / DEFER (D-03); include the #2033 orphan-reaping row as ALREADY PRESENT (D-35), #1677 DEFER, the O4 core-hint row, and the D-09 operator-review flag.

**Perturbation analog:** `.planning/phases/124-unix-tier-security-parity/124-PERTURBATION-EVIDENCE.md`. Structure: `## Protocol` (preflight `git diff --quiet -- crates/`; one scratch edit per row located by symbol; named selector with `running N tests`, N >= 1; `git checkout -- <file>`; re-check clean; SURVIVED rows recorded with reason and a gap test + `-rerun` row), `## Suite gaps found and closed`, then per-requirement tables `| # | Scratch edit (symbol) | Red tests | Restore |`. Label host (Windows) vs container (`cross`) sections; list tests that cannot be host-perturbed as HUMAN-UAT items.

## Shared Patterns

### Fail secure on guard failure (D-02)
**Apply to:** `terminal_prompt` (all impls), `TerminalApproval`, replay cache.
Arming failure (open, `GetConsoleMode`, `SetConsoleMode`, flush) returns `Ok(ApprovalDecision::Denied{reason})` at the approval layer (existing shape `terminal_approval.rs:67-79`; Unix currently returns `Err(SandboxInit(..))`, both callers treat Err as deny: `exec_strategy.rs:3894-3925`, `supervisor_linux.rs:568-585`), and `Err` from the helper. Never `let _ =` on a guard step.

### Explicit consent
**Apply to:** every prompt. `trim().to_ascii_lowercase()` in `{"y","yes"}` (existing at `terminal_approval.rs:~82`, upstream `is_affirmative_response`). Empty/other = deny.

### SAFETY + no unwrap
**Apply to:** all new unsafe (`terminal_prompt`, any Win32). `// SAFETY:` inside the `unsafe {}` block (style `hook_runtime_windows.rs:376`). No `.unwrap()`/`.expect()` in production (clippy `-D clippy::unwrap_used`; tests use `#[allow(clippy::unwrap_used)]`).

### Production-only scans
**Apply to:** D-06, D-12b, D-18 tests. `crate::cfg_test_regions::scan_production` + `assert_split_is_correct`; never a hand-rolled `#[cfg(test)]` classifier.

### Test env hygiene
**Apply to:** tests touching env. `test_env::EnvVarGuard::set_all` + `lock_env()`; `std::env::set_var` is a clippy `disallowed-method` outside `test_env.rs`.

### Windows path comparison
**Apply to:** `is_sensitive_root`, `is_filesystem_root`, protected-root port. Component-wise, `strip_verbatim_prefix` on both sides, case-insensitive on Windows, never string `starts_with`.

## No Analog Found

| File | Role | Data Flow | Reason |
|---|---|---|---|
| `PromptConsole` trait + FakeConsole (in `terminal_prompt.rs`) | utility | request-response | No console/tty trait seam exists in the fork; use RESEARCH Pattern 1 and upstream `99d08cb2` |
| `OutputGate` + polling stdin pump | utility | streaming | No shared stdout/stderr arbitration exists on Windows after Plan 119-03; use RESEARCH Q9 design |

## Metadata

**Analog search scope:** `crates/nono-cli/src` (RAII/SAFETY/scan patterns), `crates/nono/src/supervisor`, `.planning/phases/122-*`, `124-*`
**Pattern extraction date:** 2026-10-19
**Note:** No existing windows-sys *console-mode* wrapper exists (`pty_proxy_windows.rs` has `Drop` without `// SAFETY:` comments and `#![allow(dead_code)]`; do not copy those two traits). The best SAFETY-comment analogs are `exec_identity_windows.rs` and `hook_runtime_windows.rs`.
