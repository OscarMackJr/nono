# Phase 125: Supervisor Approval, Prompts, Diagnostics on Windows - Research

**Researched:** 2026-10-19
**Domain:** Windows console input guard (CONIN$ mode + flush), consent-prompt unification, approval-id / replay-cache hygiene, Windows supervisor output/input arbitration, grant-suggestion guard, `nono why` fidelity bundle, Unix PTY approval handoff
**Confidence:** MEDIUM-HIGH (code facts are HIGH, all read at symbol level; Windows console arbitration behaviour of the stdin pump is MEDIUM/LOW and routed to HUMAN-UAT)

<user_constraints>
## User Constraints (from CONTEXT.md)

D-01..D-22 are LOCKED. They are copied by reference, not re-stated in full; the planner MUST read `125-CONTEXT.md` `<decisions>` verbatim. One-line digest of what binds the plan:

### Locked Decisions
- D-01 process rules: every new test RED on the pre-change fork + perturbation proof; sequential perturbation, no `crates/` edits during one; cross-target clippy on both targets (`cross` linux-gnu, `cargo-zigbuild` darwin, `SDKROOT` unset; only accepted errors are the 3 dead-code errors in `crates/nono-cli/tests/boundary_pointer_banner.rs`); every selector runs >= 1 test (packages `nono-sandbox`, `nono-sandbox-proxy`, `nono-sandbox-cli --bin nono`); Windows `--bin nono` baseline is 9 known failures; `.planning/` text describes only the fork; never run `gsd-sdk` STATE/ROADMAP writers; `make` absent; binary-mode writes for any scripted rewrite (LF vs CRLF breaks `include_str!` scans).
- D-02 fail secure: a guard that cannot be armed DENIES.
- D-03 disposition vocabulary ABSORB / ADAPTED / ALREADY PRESENT / ALREADY SAFE / SKIP / DEFER, symbol-level; ALREADY SAFE gets a characterization test (explicit RED exception).
- D-04 plan by CLASS; a test asserts the same rule across mirror sites. D-05 audit-before-act (123 D-07) stays.
- D-06 one fork-owned `terminal_prompt` helper; ALL consent prompts route through it; source-scan/structural test. D-07 Windows guard sequence (open CONIN$ R+W, mode force + RAII restore, write prompt, arming delay, flush, read). D-08 Unix guard (termios restore + delay + tcflush); one guard not two. D-09 explicit `y`/`yes` only; `[Y/n]` -> `[y/N]` (flag for operator review). D-10 trait seam + fake console; live checks in HUMAN-UAT.
- D-11 #2033 id slice ALREADY SAFE (orphan-reaping + lexical-why SKIP). D-12a concurrency tests for both generators; D-12b cap Windows `seen_request_ids` at 4096 with Unix overflow semantics, one shared constant + test; D-12c replace `url-{pid}` with a random id.
- D-13 Unix #1254+#1527 (see correction below: #1527 is ADAPTED not a clean ABSORB). D-14 Windows ADAPTED (a: shared output lock + bounded buffer, b: gate stdin pump, c: shared-console residual documented, NO deny mode). D-15 establish whether prompts can be concurrent; serialize if so.
- D-16 `is_sensitive_root` guard at `query_ext::suggested_flag_parts`; D-17 env vars untrusted, validated helpers, fail closed toward exact path; D-18 every suggestion site routes through the guard + enumeration test; D-19 ADR-86 D-02 rendering stays CLI-side, no Windows footer; D-20 `is_shell_safe_hostname` on every `--allow-domain` suggestion; D-21 per-PR dispositions (#1816/#1554/#1556/#1638/#1751/#2047); D-22 #1677 DEFER to FUT-12.

### Claude's Discretion
Wave layout, helper module name/location, disposition doc filename (suggested `125-APPR-DISPOSITIONS.md`), and how the D-14a buffering is bounded (bounded, must not block the child indefinitely).

### Deferred Ideas (OUT OF SCOPE)
#1677 approval backends/registry (FUT-12, with #1879); Windows denial footer rendering #1992/#1816; #2047 `NetworkDenialAuditConfig` CLI/profile surface; #2033 orphan-reaping slice; WPATH-03 deny-matching semantics (Phase 126); todo `20261017-windows-redaction-policy-gap`.
</user_constraints>

<phase_requirements>
## Phase Requirements

| ID | Description | Research Support |
|----|-------------|------------------|
| APPR-01 | Keystrokes queued before a prompt is armed cannot confirm it (Windows console-mode analogue of the termios guards) | Q1/Q2: exact Win32 sequence + upstream code shape; Q3: full consent-prompt inventory + scan rule; Q4: Unix guard consolidation; Q5: `[Y/n]` sites |
| APPR-02 | Approval ids unique under concurrency | Q6/Q7: Unix cap behaviour, Windows replay flow, shared-helper design, `generate_request_id` visibility, url-id consumers |
| APPR-03 | Neither prompt nor child output lost around an approval prompt | Q8: #1254/#1527 hunk map (with 3 missing-symbol corrections); Q9: Windows threading, echo gate, stdin pump |
| APPR-04 | Denial guidance never proposes over-broad grants; rendering stays CLI-side | Q10/Q11: sensitive-root helpers + suggestion-site inventory (incl. a NEW core-lib site); Q12: `why` bundle mapping |
</phase_requirements>

## Summary

The phase is mostly a consolidation exercise. The fork has SIX consent-granting readers that each open stdin, `/dev/tty` or `CONIN$` differently, and none discards type-ahead (the Unix `PromptTerminalGuard` does a `tcflush` with no delay and swallows every error, i.e. it is fail-open relative to D-02). The Windows `TerminalApproval` opens `CONIN$` read-only via `File::open`, which cannot satisfy `FlushConsoleInputBuffer` (needs `GENERIC_WRITE`). The correct move is one `terminal_prompt` module with a console trait seam; a generic ordering algorithm (arm, notice, delay, flush, prompt, read, restore) shared by a Windows console impl and a Unix termios impl, and a source scan over the whole `src/` tree that forbids prompt readers outside it.

Three findings change the plan relative to CONTEXT: (1) **#1527 does not apply cleanly** to the fork's `pty_proxy.rs` (it depends on `MasterProxyOutcome`/`proxy_master_to_client_once`, `leave_attach_screen(bool)` and `prepare_parent_output_area`, none of which exist; the fork has `proxy_master_to_client() -> bool` and a no-arg `leave_attach_screen()`), so it is ADAPTED. (2) **`overlapping_protected_root` is `#[cfg(not(windows))]`** and has zero Windows callers, so D-16's "on both: protected roots" needs the #1941 primitive `profile_save_target_overlaps_protected_root` (cross-platform) ported with explicit verbatim-prefix normalization, not the gated function. (3) **There is a grant-suggestion site in the core library CONTEXT does not list**: `nono/src/sandbox/windows.rs:2619/2639` emit `--allow {parent-of-exe-or-interpreter}` (read-write, parent directory, can be a drive root). It falls under APPR-04 and D-04.

D-15 is answered: on Windows exactly ONE capability-pipe server thread per supervised run services AIPC and file requests serially from one loop, so two `TerminalApproval` prompts cannot be live concurrently within a run; a process-wide prompt mutex inside the helper is still recommended (it is also the anchor for the D-14a output gate). The D-14b stdin-pump gate has a real hazard: the pump is parked in a blocking `stdin.read`, so a flag checked after the read returns does not keep the pump from eating the operator's answer; the fix is a polling pump (details in Q9), with the residual routed to HUMAN-UAT.

**Primary recommendation:** Build `terminal_prompt` first (trait + generic algorithm + Windows/Unix impls + fake console + whole-tree source scan), migrate every consent site and flip default-yes in one plan, then do the replay-cache/id work, the grant-suggestion guard, the `why` bundle, and the Unix PTY/formatter/seccomp slices in separate plans ordered to avoid same-file waves (decomposition below).

## Architectural Responsibility Map

| Capability | Primary Tier | Secondary Tier | Rationale |
|------------|-------------|----------------|-----------|
| Consent prompt guard (mode, flush, delay, read) | CLI (`nono-cli` `terminal_prompt`) | — | UX + policy; library stays policy-free (CLAUDE.md boundary table) |
| Approval-id generation (child side) | Core lib (`nono::supervisor::aipc_sdk`) | CLI (`open_url_runtime`) | SDK already owns it; expose one cross-platform generator |
| Replay cache cap + dedupe | CLI supervisors (Unix `exec_strategy`, Windows `exec_strategy_windows`) | — | Supervisor policy; share ONE helper/constant in an always-compiled CLI module |
| Windows echo/prompt arbitration | CLI Windows supervisor | `terminal_prompt` gate | Console I/O is supervisor-owned after Plan 119-03 |
| Unix PTY relay pause | CLI `pty_proxy` | `exec_strategy`, `supervisor_linux` | Existing ownership |
| Grant-suggestion guard | CLI `query_ext` | Core lib `sandbox/windows.rs` message sites | `nono why` + formatter + profile-save share `suggested_flag_parts` |
| Covering-capability primitive (#1638) | Core lib (`CapabilitySet::scan_covering`) | CLI `query_ext::query_path` | Policy-free query primitive |
| Denial rendering | CLI (ADR-86 D-02) | — | No rendering moves into core |

## Standard Stack

No new crates. Everything needed is already a dependency. [VERIFIED: crates/nono-cli/Cargo.toml lines 53-199; crates/nono/Cargo.toml line 43]

### Core
| Library | Version | Purpose | Why Standard |
|---------|---------|---------|--------------|
| `windows-sys` | 0.59 | `GetConsoleMode`, `SetConsoleMode`, `FlushConsoleInputBuffer` | Already in `[target.'cfg(target_os = "windows")'.dependencies]` with `Win32_System_Console` + `Win32_Foundation` enabled [VERIFIED: Cargo.toml:169] |
| `nix` | workspace, features `process, signal, fs, user, term, resource` | `tcgetattr/tcsetattr/tcflush`, `openpty` (test) | `term` already enabled on linux + macos tables [VERIFIED: Cargo.toml:153,162] |
| `getrandom` | 0.4 | 128-bit request ids | In `nono` (all targets, `Cargo.toml:43`); in `nono-cli` ONLY under the windows target table (`Cargo.toml:173`) [VERIFIED] |
| `dirs` | 6 (dirs-sys 0.5.0) | Known-folder home/AppData on Windows | `dirs::home_dir()` -> `SHGetKnownFolderPath(FOLDERID_Profile)`, `config_dir` -> `RoamingAppData`, `data_local_dir` -> `LocalAppData` [VERIFIED: dirs-sys-0.5.0/src/lib.rs:153-181] |

### Supporting
| Library | Purpose | When to Use |
|---------|---------|-------------|
| `crate::cfg_test_regions::scan_production` | Excludes `#[cfg(test)]` regions + comments from source-scan gates | EVERY new source-scan test (D-06, D-12b, D-18). Three prior gates drifted when this was hand-rolled (Phase 117 WR-01) [VERIFIED: cfg_test_regions.rs:1-60] |
| `crate::test_env::EnvVarGuard` + `config::test_env_lock` | Env mutation in tests (`std::env::set_var` is `disallowed-methods` in clippy.toml) | Only if a test must mutate env; prefer injected roots (see Q10) |

### Alternatives Considered
| Instead of | Could Use | Tradeoff |
|------------|-----------|----------|
| `std::fs::OpenOptions` on `\\.\CONIN$` (read+write) | `CreateFileW` directly | std already passes GENERIC_READ\|GENERIC_WRITE for `.read(true).write(true)`; no new unsafe. `CreateFileW` feature (`Win32_Storage_FileSystem`) is enabled anyway if ever needed [VERIFIED: windows-sys src, Cargo.toml:169] |
| Add `getrandom` to nono-cli Unix deps for D-12c | Expose `nono::supervisor::generate_request_id()` publicly | Recommended: core fn, no Cargo.toml / lockfile change (getrandom already in lock via `nono`) |

**Installation:** none. **Version verification:** no package is added; `cargo tree -p nono-sandbox-cli` unchanged. Toolchain on host: rustc 1.98.1 / cargo 1.98.1 [VERIFIED: shell].

## Package Legitimacy Audit

No external packages are installed or added by this phase. `windows-sys`, `nix`, `getrandom`, `dirs` are existing pinned dependencies. slopcheck not run (nothing to check).

**Packages removed due to slopcheck [SLOP]:** none. **Packages flagged [SUS]:** none.

## Architecture Patterns

### System Architecture Diagram

```
 consent sites (6)                           terminal_prompt  (NEW, cross-platform module)
 TerminalApproval ─┐                         ┌──────────────────────────────────────────────┐
 prompt_cwd_sharing├─ consent_prompt_available() ─► gate (stderr tty + console/tty openable)  │
 rollback_ui       │                         │  read_consent_line(prompt)                    │
 learn_runtime Cont│─────────────────────────►  1 PromptSession::begin()  (static Mutex,      │
 profile_save::    │                         │      prompt_active=true, newline if mid-line)  │
  confirm/typed_word                         │  2 PromptConsole::arm()   [Win: CONIN$ R+W,    │
                   ┘                         │      Get/SetConsoleMode, RAII restore;         │
                                             │      Unix: /dev/tty R+W, tcgetattr/tcsetattr,  │
 Windows start_logging echo ◄──write_child_output()──  RAII restore]   Err => DENY (D-02)    │
 (child bytes) ── if prompt_active: bounded buffer   │  3 write notice  4 sleep(1s)           │
                                             │  5 discard_pending_input()  [Flush/tcflush]    │
 Windows NoPty stdin pump ◄─ polls prompt_active ──  │  6 write prompt  7 read_line           │
                                             │  8 drop: restore mode, flush held output       │
                                             └──────────────────────────────────────────────┘
 replay cache:  Unix handle_supervisor_message ─┐
                Windows handle_windows_supervisor_message_inner ─┴─► request_ids::check_and_record (cap 4096)
 suggestion sites ─► query_ext::suggested_flag_parts ─► is_sensitive_root(parent)  ─► exact path (+ -file flag)
```

### Recommended Project Structure
```
crates/nono-cli/src/
├── terminal_prompt.rs      # NEW  trait PromptConsole, generic run_consent_prompt, PromptSession/OutputGate,
│                           #      #[cfg(windows)] WindowsConsole, #[cfg(unix)] TtyConsole, FakeConsole (test)
├── request_ids.rs          # NEW  MAX_TRACKED_REQUEST_IDS + check_and_record (always compiled)
├── query_ext.rs            # is_sensitive_root, is_shell_safe_hostname, guarded suggested_flag_parts
└── ../nono/src/supervisor/ # generate_request_id() made pub + cross-platform (aipc_sdk.rs or types.rs)
```

### Pattern 1: Trait-seamed guard (D-10)
**What:** the ordering contract lives in ONE generic function; real consoles and a fake implement `PromptConsole`.
**Example (shape to port; upstream Unix body is in the Code Examples):**
```rust
pub(crate) trait PromptConsole {
    fn arm(&mut self) -> Result<()>;                 // save mode + force line mode; Err => DENY
    fn write_str(&mut self, s: &str) -> Result<()>;
    fn discard_pending_input(&mut self) -> Result<()>;
    fn read_line(&mut self) -> Result<String>;
    // restore-on-Drop is the impl's RAII, so every exit path (incl. panic) restores
}
pub(crate) fn run_consent_prompt<C: PromptConsole>(
    c: &mut C, prompt_line: &str, delay: Duration, sleep: &dyn Fn(Duration),
) -> Result<String> {
    c.arm()?;
    c.write_str("Input enables in 1 second \u{b7} early keys ignored")?;
    sleep(delay);
    c.discard_pending_input()?;
    c.write_str(&format!("\r{ERASE}{prompt_line}"))?;   // Windows: pad-overwrite, no ANSI (see Pitfall 6)
    c.read_line()
}
```

### Pattern 2: One shared replay helper (D-12b/D-04)
`request_ids::check_and_record(seen: &mut HashSet<String>, id: &str) -> Result<(), &'static str>` returning the denial reason (`"Duplicate request_id rejected (replay detected)"` / `"Request replay cache is full; refusing request"`). Both dispatchers call it; a source scan asserts neither contains `seen_request_ids.contains(` / `.len() >= ` any more.

### Anti-Patterns to Avoid
- **Guard that swallows errors** (`PromptTerminalGuard::new`, profile_save_runtime.rs:~524-560 returns a no-op guard on `try_clone`/`tcgetattr`/`tcsetattr` failure and ignores `tcflush`): violates D-02. Replace, do not reuse.
- **Flag checked after a blocking read** for the stdin pump (Q9).
- **A scan that names its target function** (blind by construction; P115 V-01). Walk the whole `src/` tree.
- **Hand-rolled `#[cfg(test)]` classification** in a new scan. Call `scan_production`.
- **String `starts_with` / `==` on paths** for sensitive roots (CLAUDE.md footgun 1). Component comparison only.

## Don't Hand-Roll

| Problem | Don't Build | Use Instead | Why |
|---------|-------------|-------------|-----|
| Production-vs-test source split | a new regex/brace counter | `crate::cfg_test_regions::scan_production` | Three prior gates disagreed; one implementation exists |
| Verbatim-prefix strip | a third copy | `query_ext::strip_verbatim_prefix` (cfg-split, same module as the guard) and `protected_paths::normalize_for_compare` / `resolve_path` | Both exist; the guard sits in `query_ext` |
| Windows case-insensitive path prefix/equality | `to_lowercase()` on strings | component-wise `eq_ignore_ascii_case` in the guard (the core lib's `windows_paths_*_case_insensitive` are `pub(crate)` to `nono`, not reachable from the CLI) | NTFS is case-insensitive; `Path` equality on `Normal` components is case-sensitive |
| 128-bit random id | `rand` + format | `getrandom::fill` via the existing `generate_request_id` body | Already CSPRNG-backed |
| Raw-mode/termios save-restore | ad-hoc `tcsetattr` | `TermiosRestoreGuard` ported from upstream (restores on Drop incl. panic) | One guard, not two (D-08) |
| Known-folder lookup | `std::env::var("USERPROFILE")` | `dirs::home_dir()`/`config_dir()`/`data_local_dir()` + `config::validated_home()` | Env is attacker-controlled (D-17) |

**Key insight:** the dangerous bugs here are class bugs (a mirror site that does not follow the rule), so every rule needs a tree-walking enumeration test, not a per-site test.

## Runtime State Inventory

Not a rename/refactor/migration phase. One persistence-adjacent note: `audit_commands.rs:~118` `dedupe_capability_decisions_by_request_id` keeps the LAST record per id, so an id collision would silently merge audit rows; the Windows cap in D-12b must not change what is written to the ledger for a duplicate (a replayed id is still recorded as a denied decision, existing test `capability_decisions_replayed_request_id_is_not_collapsed` at audit_commands.rs:1226). No stored data, service config, OS registration, secrets or build artifacts carry a renamed string. None - verified by grep.

## Research Answers (symbol-level)

### Q1 - D-07: FlushConsoleInputBuffer access, windows-sys paths, features
- **Docs:** "The handle must have the **GENERIC_WRITE** access right." [CITED: learn.microsoft.com/en-us/windows/console/flushconsoleinputbuffer]. `GetConsoleMode` and `SetConsoleMode` both require **GENERIC_READ** on the handle [CITED: .../getconsolemode, .../setconsolemode]. `CreateFile("CONIN$")` lets the caller choose the access mask [CITED: .../console-handles].
- **The fork's current open is insufficient:** `terminal_approval.rs:65` uses `std::fs::File::open(r"\\.\CONIN$")` = read-only. Under the documented contract `FlushConsoleInputBuffer` on it fails with `ERROR_ACCESS_DENIED` [documented access requirement CITED; the exact errno observed is ASSUMED - confirm in the first live run]. Use `std::fs::OpenOptions::new().read(true).write(true).open(r"\\.\CONIN$")` (std maps this to GENERIC_READ|GENERIC_WRITE). [ASSUMED: std mapping; standard and widely relied on]
- **Paths (windows-sys 0.59):** `windows_sys::Win32::System::Console::{GetConsoleMode, SetConsoleMode, FlushConsoleInputBuffer, ENABLE_LINE_INPUT (2), ENABLE_ECHO_INPUT (4), ENABLE_PROCESSED_INPUT (1), ENABLE_EXTENDED_FLAGS (128), CONSOLE_MODE}`; `CONSOLE_MODE = u32`; handle type `windows_sys::Win32::Foundation::HANDLE` (`*mut c_void` in 0.59; use `AsRawHandle::as_raw_handle() as HANDLE`). `CreateFileW` is in `Win32_Storage_FileSystem`. [VERIFIED: `~/.cargo/registry/src/*/windows-sys-0.59*/src/Windows/Win32/System/Console/mod.rs:15,37,75,132-139`; `Storage/FileSystem/mod.rs:68`]
- **Features already enabled** in `crates/nono-cli/Cargo.toml:169`: `Win32_System_Console`, `Win32_Foundation`, `Win32_Storage_FileSystem`. NO Cargo.toml feature change needed. `pty_proxy_windows.rs` already imports from `Win32::System::Console` (precedent). [VERIFIED]
- **Mode to set:** `new = (saved & !(ENABLE_VIRTUAL_TERMINAL_INPUT 0x200 | ENABLE_WINDOW_INPUT 0x8 | ENABLE_MOUSE_INPUT 0x10)) | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT`. ECHO is only valid with LINE_INPUT [CITED: setconsolemode doc]. Do not touch `ENABLE_EXTENDED_FLAGS`/QUICK_EDIT (omitting EXTENDED_FLAGS leaves quick-edit/insert unchanged; per the doc the pair is how they are toggled). Restore the exact saved value on Drop.
- `consent_prompt_available()` on Windows = CONIN$ opens R+W and `GetConsoleMode` succeeds (this is the "console exists" probe; `is_terminal()` on a `File` works too).

### Q2 - D-07: upstream `CONSENT_INPUT_DELAY` and code shape
`const CONSENT_INPUT_DELAY: Duration = Duration::from_secs(1);` in upstream `crates/nono-cli/src/terminal_prompt.rs` (99d08cb2). [VERIFIED: `git show 99d08cb2`]. Upstream (Unix only) exposes `consent_prompt_available() -> bool` (`open_tty().is_ok_and(|t| t.is_terminal())`), `read_consent_line(prompt) -> Result<String>`, private `read_consent_line_from(tty, prompt, delay)`, `TermiosRestoreGuard{tty,saved}` (Drop -> `tcsetattr(TCSANOW, &saved)`), `configure_line_input(&mut Termios)` (identical flags to the fork's `profile_save_runtime::configure_prompt_termios`), and an `openpty` test. Sequence upstream: `tcgetattr` -> guard -> `tcsetattr(prompt termios)` -> write "Input enables in 1 second - early keys ignored" -> `sleep(delay)` -> `tcflush(TCIFLUSH)` -> write `\r\x1b[2K{prompt}` -> `BufReader::read_line`. Every step propagates `Err`. Also upstream passes only the FINAL prompt line (details are `eprintln!`ed first by the caller) and `is_affirmative_response` = `trim().to_ascii_lowercase()` in `{"y","yes"}`. Upstream's #1863 `migration.rs` hunks are N/A (the fork has no `migration.rs` [VERIFIED: ls]); #1852 `RawTtyGuard`/selector is SKIP per CONTEXT (0 hits [VERIFIED]).
**Port notes:** (a) fork's File-kind prompt is ONE multi-line string ending `[y/N] ` (terminal_approval.rs `build_prompt_text`); split on the last `\n` so the header is `eprint!`ed and only the last line goes to the helper. (b) AIPC templates end `[y/N]` with no trailing space; the helper appends one space. (c) Keep `Ok(Denied{reason:"No console available for interactive approval"})` wording on Windows arming failure so the existing test `windows_no_console_denies_gracefully` (terminal_approval.rs:~525) stays valid; on Unix change the current `Err(SandboxInit("Failed to open /dev/tty"))` to the same `Ok(Denied)` (both callers already treat Err as deny: exec_strategy.rs:3894-3925, supervisor_linux.rs:568-585).

### Q3 - D-06: every prompt reader (consent vs not)

| # | Site (file:line) | Reads | Platform | Class | Notes |
|---|------------------|-------|----------|-------|-------|
| 1 | `terminal_approval.rs:59-83` `TerminalApproval::request_capability` | `/dev/tty` (unix) / `CONIN$` read-only (win) | all | **CONSENT** | construct once at `supervised_runtime.rs:419` |
| 2 | `output.rs:1477-1507` `prompt_cwd_sharing` | `stdin().lock().read_line` | all | **CONSENT** | called `sandbox_prepare.rs:736`; gate is `stdin().is_terminal()` -> becomes `consent_prompt_available()` |
| 3 | `rollback_ui.rs:22-43` `review_and_restore` | `stdin().lock().read_line` | all | **CONSENT** (destructive restore) | called `rollback_runtime.rs:827` |
| 4 | `learn_runtime.rs:62-72` "Continue? [y/N]" | `stdin().read_line` | all (learn runs UNSANDBOXED) | **CONSENT** | |
| 5 | `profile_save_runtime.rs:220` `confirm` + `:235` `confirm_typed_word` -> `read_input_line` -> `prompt_read_line` (:474) | `/dev/tty` | unix (`cfg(not(windows))`, main.rs:88) | **CONSENT** | `prompt_read_line` ALSO serves profile-NAME entry (`prompt_profile_name`) |
| 6 | `profile_cmd.rs:417-440` `promote_confirm` Windows branch | `stdin().lock().lines()` | **dead**: `mod profile_cmd` is `#[cfg(not(target_os="windows"))]` (main.rs:~85) | CONSENT (unreachable) | DELETE the Windows branch (it also default-yes capable); Unix branch delegates to #5 |
| 7 | `learn_runtime.rs:289` `read_input_line` | `stdin().read_line` | non-Windows | NOT consent (profile NAME text) | route through helper's non-consent entry anyway so the scan has zero exemptions here |
| 8 | `startup_prompt.rs:23` | `/dev/tty` write-only | unix | NOT a reader | exempt (write) |
| 9 | `profile_save_runtime.rs` `open_tty_writer` | `/dev/tty` write-only | unix | NOT a reader | exempt (write) or move into the helper |
| 10 | stdin non-prompt readers: `claude_code_hook.rs:22` (hook JSON), `bin/nono-wfp-service.rs:1878` (activation payload), `session_commands_windows.rs:456` (attach stdin->pipe pump), `exec_strategy_windows/supervisor.rs:~1095` (child stdin pump), `pty_proxy.rs` (PTY relay), `exec_strategy.rs:3003/3023` (termios save/restore, not a read), `profile_save_runtime.rs:48` (`is_terminal` only) | | | NOT consent | explicit allowlist, each with a one-line justification |

Not in the fork: `migration.rs`, any `dialoguer`/`inquire` use [VERIFIED: grep of `y/N|Y/n|dialoguer|inquire` across nono-cli, nono, nono-proxy].

**Proposed scan rule (test in `terminal_prompt.rs`, uses `scan_production`; walk `CARGO_MANIFEST_DIR/src` recursively, do NOT `include_str!` a hand list):** for every `.rs` file except `terminal_prompt.rs`, over production lines only, fail on:
- R1: `read_line(` (the only legitimate hits are file `BufReader`s: `session_commands.rs:~914`, `session_commands_windows.rs:~814` -> `READ_LINE_EXEMPT`, each with a justification string);
- R2: `stdin()` unless the file is in `STDIN_ALLOW` = {`claude_code_hook.rs`, `bin/nono-wfp-service.rs`, `session_commands_windows.rs`, `exec_strategy_windows/supervisor.rs`, `pty_proxy.rs`, `exec_strategy.rs`, `profile_save_runtime.rs` (is_terminal only - delete after migration so it leaves the list)};
- R3: the literals `"/dev/tty"` or `CONIN$`, unless the file is in `TTY_WRITE_ALLOW` = {`startup_prompt.rs`} (and `profile_save_runtime.rs` ONLY if `open_tty_writer` stays; prefer moving it, making this exemption empty);
- R4: the strings `[Y/n]` anywhere in production text (D-09).
The allowlists ARE the inventory: a new file that reads stdin fails until it is classified. Perturbation proof: add `let _ = std::io::stdin().read_line(&mut s);` to a file not on any list -> test names the file. Also assert each allowlist entry still matches (an allowlisted file that no longer has the token fails, so lists cannot rot).

### Q4 - D-08: does `PromptTerminalGuard` fit as the single Unix guard?
**No - replace it.** `PromptTerminalGuard::new` (profile_save_runtime.rs:~524-560) is infallible by construction: `try_clone` failure -> no-op guard, `tcgetattr` failure -> no-op guard, `tcsetattr` failure -> no-op guard, `tcflush` result discarded, no delay. That is fail-open vs D-02 and has no arming delay. The upstream `TermiosRestoreGuard` (propagating errors) is the single guard. Constraints: `profile_save_runtime` is `#[cfg(not(target_os = "windows"))]` (main.rs:88-89); the new `terminal_prompt` module must be ALWAYS compiled (Windows needs it) with `#[cfg(unix)]` / `#[cfg(windows)]` impl blocks, and nix must not leak into the Windows build. Dedupe `configure_prompt_termios` (profile_save_runtime.rs:~560, `pub(crate)`) into `terminal_prompt` and update its only external user, the test at `exec_strategy.rs:~5064` (`test_configure_startup_prompt_termios_restores_cooked_input`). `prompt_read_line` becomes a thin wrapper over the helper (consent entry for `confirm*`, no-delay text entry for names). This file is not Windows-compilable, so every edit to it needs both cross gates (D-01).

### Q5 - D-09: default-yes `[Y/n]` sites
- `profile_save_runtime.rs:110-114` (`confirm(.., true)` with prompt "...denied paths? [Y/n] ") [VERIFIED]
- `learn_runtime.rs:215-221` (`"... with discovered paths? [Y/n] "`, `default_yes = true`) [VERIFIED]
- `profile_save_runtime.rs:220-228` `confirm(prompt, default_yes)` returns `default_yes` on empty input, and `profile_cmd.rs:417-436` `promote_confirm(prompt, default_yes)` Windows branch (dead) does the same.
**Class fix:** delete the `default_yes` parameter from `confirm` and `promote_confirm` so default-yes is unrepresentable; update the two default-true call sites and the `learn_runtime` tuple `(prompt_text, default_yes)` at :207-223 to a single `[y/N]` text. Existing call sites with `false`: `learn_runtime.rs:271`, `profile_cmd.rs:558,566`. R4 of the scan enforces no `[Y/n]` literal returns.

### Q6 - D-12b: Unix `MAX_TRACKED_REQUEST_IDS` and Windows `seen_request_ids`
- **Unix:** `const MAX_TRACKED_REQUEST_IDS: usize = 4096;` (`exec_strategy.rs:173`, private, `cfg(not(windows))` via module alias). Enforced in `handle_supervisor_message` (`exec_strategy.rs:3820-3847`): if `contains(id)` -> reason `"Duplicate request_id rejected (replay detected)"`; else if `len() >= MAX` -> `"Request replay cache is full; refusing request"` -> `record_denial(PolicyBlocked)` + send `Decision::Denied`, **return** (id is NOT inserted); else `insert`. So at the cap: new requests are DENIED, never accepted unchecked; ids already in the set keep returning "duplicate". Two loops create the set (`exec_strategy.rs:3127` non-Linux, `:3475` Linux). [VERIFIED]
- **Windows:** one `HashSet` per capability-pipe thread (`supervisor.rs:599`, never reset on reconnect, comment :649). Dispatcher `handle_windows_supervisor_message_inner` (:2011): `contains` -> Denied dup (audit entry + ledger emit + response) :2071-2086; otherwise `insert` :2088 **before** the session-token check (:2092). No cap today - unbounded growth, and the insert-before-auth ordering means invalid-token requests also consume slots (parity with Unix, which inserts before the protected-root/approval path). Recommendation: keep parity (insert before token check) but note a cap-fill is a deny-DoS only, never a grant. [VERIFIED]
- **Reachability:** `exec_strategy` is a cfg-aliased module (`main.rs:35-39`: Unix -> `exec_strategy.rs`, Windows -> `exec_strategy_windows/mod.rs`), so the Unix private const is NOT reachable from the Windows module. **Shared location:** new always-compiled `crates/nono-cli/src/request_ids.rs` holding `pub(crate) const MAX_TRACKED_REQUEST_IDS` and `pub(crate) fn check_and_record(&mut HashSet<String>, &str) -> Result<(), &'static str>`; both dispatchers call it; delete the private const. The D-04 mirror test = (a) unit tests of `check_and_record` (dup, cap, no-insert-at-cap) runnable on the Windows host, (b) `scan_production` over `exec_strategy.rs` and `exec_strategy_windows/supervisor.rs` asserting neither contains `seen_request_ids.contains(` or `MAX_TRACKED_REQUEST_IDS` literal definitions.
- The Windows duplicate path writes an `AuditEntry` + ledger event (keep that behaviour); the cap-reached path must do the same (new reason string) and respect 123 D-07 (denials are not strict-append; `emit_to_ledger` warn-and-continue is the existing denial shape).

### Q7 - D-12a/c: `generate_request_id`, `open_url_runtime`, "url-" consumers
- `aipc_sdk.rs:330` is `#[cfg(target_os = "windows")] fn generate_request_id() -> Result<String>` - **private and Windows-only** (32 lowercase hex chars from `getrandom::fill` of 16 bytes). It is the CHILD-side SDK generator (used by `send_capability_request` :359). It cannot be called from `open_url_runtime.rs`, which is `use std::os::unix::...` Unix-only (`main.rs:60-64` picks `open_url_runtime_windows.rs` on Windows, and that file has no `request_id`). [VERIFIED]
- **`getrandom` is NOT a Unix dependency of nono-cli** (Cargo.toml:173 sits under the windows target table). So D-12c needs either a Cargo change or a core-lib export. **Recommendation:** make `generate_request_id` `pub` and unconditional in `nono` (re-export `nono::supervisor::generate_request_id`), keep the Windows call site, and have `open_url_runtime.rs:31` build `format!("url-{id}")` from it (keeping the prefix; nothing parses it). Additive pub fn; no `bindings/c` impact.
- **"url-" consumers:** only `nono/src/supervisor/socket.rs:644-685` tests with the literal `"url-001"` (echo round-trip, not parsed). The Unix `SupervisorMessage::OpenUrl` arm (`exec_strategy.rs:4034`) echoes `request_id` back and does **not** consult `seen_request_ids` - the pid-derived id has no replay-set effect today, so D-12c is hygiene (pid reuse could collide only in the echo), not a security fix. Say so in the disposition doc. [VERIFIED]
- **Unix generator:** `exec_strategy.rs:4382` `#[cfg(target_os="linux")] fn unique_request_id()` = `format!("{nanos:x}-{seq:x}")` with a process-global `AtomicU64::fetch_add(Relaxed)`; sole caller `exec_strategy/supervisor_linux.rs:556` as `"seccomp-{id}"`. The counter alone guarantees in-process uniqueness. Concurrency test is Linux-only -> `cross test`. [VERIFIED]

### Q8 - D-13: #1254 and #1527 mapped to the fork (Unix)
Fork facts: `pause_terminal_for_prompt` exists (`pty_proxy.rs:812`), is called only from `startup_prompt.rs:47`; `resume_terminal_after_prompt` has **zero definitions** (doc-link target only, :811); `reenter_screen_for_resume` exists (:527); `leave_attach_screen()` takes **no argument** (:1607); `proxy_master_to_client(&mut self) -> bool` exists (:696, reads one 4096-byte chunk, `#[must_use]`); `MasterProxyOutcome`, `proxy_master_to_client_once`, `prepare_parent_output_area` do not exist (the latter is referenced only in a comment at :491). `run_supervisor_loop` (both cfgs, `exec_strategy.rs:3116` non-Linux, `:3453` Linux) already holds `pty: Option<&mut PtyProxy>` and passes `pty.as_deref_mut()` elsewhere. The loop doc at :3440 already claims "relay is paused" (stale). [VERIFIED]

| Upstream hunk | Fork symbol / site | Disposition |
|---|---|---|
| #1254 `request_approval_with_relay_paused(config, request, pty)` | new fn in `exec_strategy.rs`; fork method is `request_capability` (upstream renamed it `request_approval`) | ABSORB, rename |
| #1254 `resume_terminal_after_prompt` (uses `saved_termios`, `set_terminal_raw`, `reenter_screen_for_resume`) | add to `pty_proxy.rs` next to `pause_terminal_for_prompt`; `set_terminal_raw` - confirm it exists (`grep set_terminal_raw`) | ABSORB |
| #1254 `handle_supervisor_message(.., pty: Option<&mut PtyProxy>)` + 2 call sites | fork sites `exec_strategy.rs:3195` (non-Linux loop) and `:3576` (Linux loop); the two approval calls at `:3894` and `:3946` | ABSORB (+`#[allow(clippy::too_many_arguments)]`) |
| #1254 `SeccompNotificationState{rate_limiter,denials,trust_interceptor,pty}` + `handle_seccomp_notification(.., state)` | fork passes 3 loose args at `exec_strategy.rs:3604`; approval call `supervisor_linux.rs:568` | ABSORB (struct grouping is for clippy arity) |
| #1254 tests: `resume_terminal_after_prompt_is_noop_without_terminal_client`; `socket_access_run.rs` env `NONO_NO_SAVE_PROMPT=1` + `UnixDatagram` import gate | fork tests dir has `socket_access_run.rs` | ABSORB; **this integration test silently skips in the cross container (no python)** - do not count it as proof |
| #1527 `relay_ready_master_output_once` (poll(0) then one `proxy_master_to_client_once`) | call the fork's `proxy_master_to_client()` instead; add `let _ =` for `#[must_use]` | **ADAPTED** (missing `_once`/outcome enum) |
| #1527 `pause_terminal_for_prompt` body: drain, re-check `is_terminal` client, `leave_attach_screen(in_alt)`, newline if `col>0`, `prepare_parent_output_area()` | fork has no-arg `leave_attach_screen()` and no `prepare_parent_output_area` | **ADAPTED**: drain first, keep the "client detached while draining" re-check, newline if `screen.cursor_position().1 > 0` and not alt-screen (both exist, :254, :1036-area), SKIP the area-clear (its dependency commit f782ddcd is not absorbed; record as DEFER) |
| #1527 tests `relay_ready_master_output_once_forwards_pending_output` / `..._processes_one_chunk` | need `build_test_proxy_with_master` (exists, 3 hits) and a `UnixStream` pair | ABSORB (run under `cross test`) |
| `startup_prompt.rs:47` caller | must `resume_terminal_after_prompt` after notify, or the doc-link fix is incomplete | included in the fix |
All of this is Unix-only: cross clippy BOTH gates (D-01); macOS cannot run the PTY tests (compile-only).

### Q9 - D-14/D-15: Windows threading, echo, stdin pump
- **Concurrent prompts (D-15) - NO within a run.** `start_capability_pipe_server` (`supervisor.rs:483-700`) spawns ONE thread that binds one `SupervisorSocket` and loops `recv_message_with_timeout` -> `handle_windows_supervisor_message` -> (inside) `approval_backend.request_capability` (:2200). AIPC (Event/Mutex/Pipe/Socket/JobObject) and File requests arrive on the same pipe and are handled serially. One `Arc<TerminalApproval>` per supervised run (`supervised_runtime.rs:419`); `TerminalApproval` is a unit struct with no lock. The only other approval entry is `WindowsSupervisorDenyAllApprovalBackend` (no prompt). The daemon (`nono-agentd`) never constructs `TerminalApproval` [VERIFIED: grep]. Other prompts (cwd-share pre-launch, rollback post-exit, learn) run before/after the supervised child, not during. **Still add** a process-wide `static PROMPT_LOCK: Mutex<()>` taken by `PromptSession::begin` (cheap, makes the invariant structural, and is the anchor for the output gate). Test: two threads call the generic algorithm against one `FakeConsole`-backed lock; recorded events must be two contiguous blocks (not interleaved).
- **Echo (`start_logging`, `supervisor.rs:~740-900`):** a detached `std::thread` drains `source_handle` (merged child stdout+stderr pipe) in 4096-byte chunks, writes the session log first (load-bearing, :845), then `console_stdout = Some(std::io::stdout())` echo when `!is_windows_detached_launch()` (:791, :854-857), then forwards to the `nono attach` pipe under `active_attachment` lock. Prompt text goes via `eprint!` (stderr handle) from the pipe thread. There is no shared lock between the two. [VERIFIED]
- **Bounded gate design:** `terminal_prompt::OutputGate` (`static`): `Mutex<GateState{prompt_active, held: Vec<u8>, dropped: u64, last_byte_nl: bool}>`. `write_child_output(sink, buf)`: lock; if `!prompt_active` write+flush to the sink **while holding the lock** (so `begin` cannot start mid-write); else append to `held` up to `MAX_HELD = 64 KiB`, count the rest in `dropped`. `PromptSession::begin`: take `PROMPT_LOCK`, lock gate, set active, emit `\r\n` if `!last_byte_nl`. `Drop`: lock, clear active, write `held` to stdout, and if `dropped > 0` write `[nono] N bytes of child output were not shown during the prompt; see the session log (nono logs <id>)`. The echo thread **never blocks on the prompt** (only a memcpy), keeps draining the pipe, and the log file already has every byte, so the cap loses nothing durable. The attach-pipe forward is untouched. Tests use a `Vec<u8>` sink (host-runnable).
- **NoPty stdin pump (`start_interactive_pipe_io`, :1062-1114):** spawned only for interactive `nono shell` on `BrokerLaunchNoPty` (`interactive_shell`); the one-shot `nono run` NoPty path has NO stdin pump (comment :1077-1080), so there the child cannot read the console at all and only the echo gate matters. The pump loops on a **blocking** `std::io::stdin().read` -> write to `stdin_write`. Hazard: if the pump is already parked in a console `ReadFile` when a prompt arms, a flag checked after the read returns does not stop it consuming the operator's answer (which console reader is served first when two reads are pending is [ASSUMED] to be the older one; confirm in HUMAN-UAT). Recommended pump: only when `stdin` is a console (`is_terminal`; if stdin is a pipe it cannot compete with `CONIN$`), loop { if `prompt_active` -> sleep 20 ms, continue; `WaitForSingleObject(stdin_handle, 50 ms)`; if signalled and still `!prompt_active` and a complete line is buffered (`PeekConsoleInputW` shows a key-down `\r`) -> `ReadFile` (returns immediately) }. `PromptSession::begin` waits for the pump's "parked" ack (an `AtomicBool`/generation counter) before arming the console. `CancelSynchronousIo` on the pump thread is the alternative; whether it cancels a pending console read is [ASSUMED] and not recommended without a live probe. Needs `Win32_System_Console` (`PeekConsoleInputW`, `INPUT_RECORD`) - already enabled - and `Win32_System_Threading`/`Win32_Foundation` (`WaitForSingleObject`) - already enabled.
- **Shared-console arms (BrokerLaunch, direct, ConPTY):** no pump exists after Plan 119-03 (`119-03-SUMMARY.md:110` removed it); the sandboxed child reads the console directly. Per D-14c: flush removes queued type-ahead, keystrokes typed DURING the prompt may reach the child; residual + HUMAN-UAT, no deny mode.

### Q10 - D-16/D-17: home / known-folder helpers, drive and UNC roots, verbatim strip
- **Helpers in `crates/nono-cli/src/config/mod.rs`:** `validated_home() -> Result<String>` (:42; Windows: `HOME` if absolute, else `USERPROFILE`, else `HOMEDRIVE+HOMEPATH`; must be absolute; **env-derived, not a known-folder call**), `nono_home_dir() -> Result<PathBuf>` (:130; `NONO_TEST_HOME` override (absolute or error), else `dirs::home_dir()` = **known-folder `FOLDERID_Profile` on Windows**), `user_config_dir()`/`profile::resolve_user_config_dir()` (profile/mod.rs:4486; Windows reads `APPDATA` env, absolute-checked, canonicalized; Unix XDG_CONFIG_HOME absolute-checked), `validated_tmpdir()`. There is **no** fork helper wrapping `SHGetKnownFolderPath` for AppData/LocalAppData; `dirs::config_dir()` / `dirs::data_local_dir()` are the known-folder-backed equivalents (dirs-sys 0.5.0). The core lib has one `SHGetKnownFolderPath(FOLDERID_ProgramData)` use (`nono/src/sandbox/windows.rs:~1260`), unrelated. [VERIFIED]
- **Env untrusted -> additive-only use.** The sensitive set is a block-list; any extra root only makes suggestions narrower, so build the set as a UNION: `{dirs::home_dir(), validated_home(), nono_home_dir(), dirs::config_dir()/data_local_dir() (Windows), resolve_user_config_dir()}` plus `C:\Users` (= parent of home). An attacker who controls an env var can only ADD roots. If the union is empty (nothing resolves), `is_sensitive_root` returns true for **every** parent (D-17 fail-closed to the exact path).
- **Test strategy independent of the 9 baseline-failing `config::tests::*` (they are env-lock `PoisonError`/state failures on this host):** make the logic pure - `fn is_over_broad_parent(parent: &Path, roots: &SensitiveRoots) -> bool` with `SensitiveRoots` an injected struct; the production `is_sensitive_root(path)` just builds `SensitiveRoots` from the helpers. The three RED tests (CONTEXT specifics) call the pure fn / `suggested_flag_parts_with(roots)` with injected roots - no env mutation, no dependence on `config::tests`.
- **Drive root / UNC share root via components (std on Windows):** `C:\` -> `[Prefix(Disk 'C'), RootDir]`; `C:\x.txt`.parent() = `C:\`; `\\srv\share\x`.parent() = `\\srv\share\` -> `[Prefix(UNC srv,share), RootDir]`; verbatim `\\?\C:\` -> `Prefix(VerbatimDisk)`, `\\?\UNC\srv\share\` -> `Prefix(VerbatimUNC)`. Rule: after `strip_verbatim_prefix`, `p` is a filesystem root iff `components()` yields exactly `{Prefix(*), RootDir}` or just `{Prefix(*)}` (drive-relative `C:`) or `{RootDir}` (`/`, `\`). Also treat a `\\server` with no share and `\\.\` device roots as roots. Unit tests are pure-lexical (no filesystem) and run on the Windows host; on Unix `Prefix` never occurs so the same function only matches `/`. Case: compare `Normal` components with `eq_ignore_ascii_case` on Windows (NTFS case-insensitivity; the fail-closed direction). [`Path::eq` is component-wise but case-sensitive for `Normal` components - ASSUMED from std behaviour; the perturbation test with `C:\USERS` vs `C:\Users` proves it]
- **Verbatim strip helpers already in the fork:** `query_ext::strip_verbatim_prefix` (:~752, cfg-split; replaces `\\?\UNC\`->`\\`, `\\?\`->``, `\??\`->``) and `protected_paths::normalize_for_compare`/`resolve_path` (:~160-190, same replace chain; `resolve_path` canonicalizes the longest existing ancestor). Use `strip_verbatim_prefix(&try_canonicalize(p))` for the candidate parent; canonicalize the parent (it exists whenever widening would apply).
- **Sensitive set (final):** Windows: any drive/UNC root; `%USERPROFILE%`-equivalent home; its parent (`C:\Users`); AppData roaming + local (known-folder); nono protected roots (below). Unix: `/`, home, XDG config/data/state/cache (derive from `resolve_user_config_dir()` + `dirs::data_dir()/state_dir()/cache_dir()` rather than raw env, per D-17). **Protected roots:** `overlapping_protected_root` is `#[cfg(not(target_os = "windows"))]` (protected_paths.rs:~110) and has no Windows caller - un-gating it just to call it would add a caller solely for this; instead port #1941's `profile_save_target_overlaps_protected_root(path,is_file,roots)` (cross-platform, ungated) and run BOTH sides through `normalize_for_compare` (upstream's body uses bare `try_canonicalize` on both - on Windows that returns `\\?\` while `ProtectedRoots::from_defaults` already stored stripped roots, so a naive port never matches; `is_sensitive_root` for protected roots also needs the "parent-of-root" direction: refuse widening to any directory that CONTAINS a protected root, e.g. `~`, `~/.local`).

### Q11 - D-18: every grant-suggestion site and the structural test
Sites (production):
1. `query_ext.rs:717` `suggested_flag_parts` <- `suggested_flag_for_path` (:712) <- `query_path` insufficient_access arm (:~192) and path_not_granted arm (:~222), `query_ext.rs:832` test, `diagnostic/formatter.rs:1926` (`suggested_flag_for_hint`), `profile_save_runtime.rs:750` `add_patch_grant` (this one consumes the TARGET to write a profile grant - the highest-impact site).
2. `query_ext.rs:~680` `suggested_flag_for_remediation` (Unix-only, `cfg(not(windows))`): `GrantPath` -> exact denial path (echo), `GrantUnixSocket` -> exact path. ALREADY SAFE (no parent widening) - characterization test.
3. `query_ext.rs:~655` `suggested_flag_for_existing_target` (Unix-only): echoes an EXISTING granted capability root with a higher mode (`formatter.rs:~1959`). Not widening, but if the user's existing cap IS home/a drive root the "upgrade" suggestion proposes `--write ~`. **Open question O3** (guard or not).
4. Domain: `query_ext.rs:267` (`--allow-domain {domain}`, Blocked), `:349` (`--allow-domain https://{domain}{path}` - **path is user-supplied and can contain shell metacharacters**; hostname rule does not cover it), `:397` (proxy_filtered). All cross-platform (`nono why --host` works on Windows).
5. **NEW, not in CONTEXT:** `nono/src/sandbox/windows.rs:~2619` and `:~2639` embed `` `--allow {program.parent()}` `` / `` `--allow {interpreter.parent()}` `` in `NonoError::UnsupportedPlatform` text (launch coverage failure). `--allow` is read+write and the parent of `C:\tool.exe` is `C:\` (drive root). The existing test at `windows.rs:~4685` asserts the message contains "--allow".
6. Core `nono/src/diagnostic/codes.rs:109-155` `suggested_flag_for_remediation`/`suggested_flag_parts`: deprecated, returns the exact `GrantPath` path (no widening) -> ALREADY SAFE, characterization test (CONTEXT already says so).
7. Generic placeholder help (`formatter.rs:1891` `--allow <path>` etc.) names no path -> not a site.
8. `learn_runtime.rs:90/101` static flag text -> not a site; `formatter.rs:2348-2357` keychain `--read-file`/`--read` for a fixed `~/Library/Keychains/login.keychain-db` -> not widening.
**Structural test:** `scan_production` over the tree: any production line that formats a grant flag (`"--allow "`, `"--read "`, `"--write "`, `"{flag} {}"`, `--allow-domain`) outside an explicit `SUGGESTION_SITES` allowlist fails; each allowlisted site is named with the guard it routes through (`suggested_flag_parts`/`is_sensitive_root`, `is_shell_safe_hostname`, or "exact-path echo"). Plus a behavioural table test over the guard (rows: drive root parent, UNC share parent, home, `C:\Users`, AppData, protected root, nested project dir (must still widen), non-existent deep path (must widen to nearest non-sensitive parent)).

### Q12 - D-20/D-21: shell-safe hostname and the per-PR hunk map
- **`is_shell_safe_hostname` (upstream 1678d8fc, formatter.rs):** `!host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '*'))`. Callers run `sanitize_for_diagnostic` first. For the fork it must live in `query_ext.rs` (formatter is Unix-only). Note `*` is a shell glob char (upstream keeps it for `*.example.com`); keep upstream's exact alphabet for parity and do NOT add a second rule. For site 4 `:349` the suffix path needs its own check (reject if any char outside `[A-Za-z0-9/._~%:@!$&'()*+,;=-]`... simpler: only suggest the URL form when the path is also within `[A-Za-z0-9/._~-]`, else fall back to the bare `--allow-domain {domain}` or no suggestion). IPv6 `[::1]` is rejected (colon) -> no suggestion, fail-closed.
- **#1554 ABSORB:** fork `why_runtime.rs:29-46` returns `Result<Vec<String>>` already but still swallows `load_network_policy` (`Err(_) => return Ok(raw allow_domain)`) and `if let Ok(resolved) = resolve_network_profile(..)`. Replace with `?` on both. Fork's `query_network` has 6 params (adds `denied_domains`), so upstream's new tests need the extra `&[]`/denied argument. RED test: unknown `network_profile` -> `resolve_allowed_domains` is `Err`.
- **#1556 ABSORB data model:** fork `SandboxState` has `bypass_protection_paths` but no `deny_paths` (grep: 0 hits in sandbox_state.rs/why_runtime.rs); `sandbox_prepare.rs:643,764` already has `prepared.deny_paths`. Add `deny_paths: Vec<String>` (`#[serde(default, skip_serializing_if = "Vec::is_empty")]`), `from_caps_with_denies`, `deny_paths_as_paths`, `WhyContext.deny_paths`, `matching_deny_path`, the `filesystem_deny` short-circuit before `query_path`, and `execution_runtime.rs:~210,806` plumbing. The two new `SandboxState` tests are portable. Windows: `matching_deny_path` uses `try_canonicalize(..).starts_with` (case-sensitive, verbatim-prefix-sensitive on Windows) - keep fork semantics per D-21, note for Phase 126 WPATH-03. Integration `tests/why_deny.rs` is new upstream: skip or port the Unix half only.
- **#1638 ABSORB:** adds `pub struct CoveringCapabilities<'a>` + `CapabilitySet::scan_covering(requested, covers)` (capability.rs), re-export in `lib.rs`, rewrites `QueryContext::query_path` (core `query.rs:72-125`) from "first covering cap decides" to "most specific wins + Read/Write union", and the CLI `query_path` (fork already has the best_covering/best_sufficient scoring loop at `query_ext.rs:~140-170`; replace with `scan_covering` and add the union arm naming both grants). **bindings/c:** `bindings/c/src/query.rs:23-60` matches `AllowReason::{GrantedPath,NetworkAllowed}` / `DenyReason::{PathNotGranted,InsufficientAccess,NetworkBlocked}`; #1638 adds NO variants, only a free-text `granted_path` ("A (read) + B (write)") and a new `'a`-lifetime struct that is not `extern "C"`, so no exhaustive-match or cbindgen header change; the gate is `cargo test --workspace --all-targets --no-fail-fast` (nono-ffi is a member) [VERIFIED: bindings/c/src/query.rs, types.rs:69-75]. nono-py/nono-ts get only a behaviour change in `query_path` (no signature change); a binding rebuild is not required but note it in the summary. **Windows fidelity risk (Open Question O2):** Windows enforcement `WindowsFilesystemPolicy::covers_path` (`nono/src/sandbox/mod.rs:540`) requires a SINGLE rule whose access contains the requested mode - it does NOT union Read and Write rules. Landlock/Seatbelt do. So the union makes `nono why --op readwrite` say ALLOWED where the Windows engine may refuse = a fail-open diagnostic. Recommend: absorb the core primitive and the CLI union, but gate the union arm `cfg(not(windows))` (Windows keeps single-cap sufficiency, over-denies safely) until WPATH verifies.
- **#1751 remainder ADAPTED:** fork `query_network` AllowAll arm (`query_ext.rs:~402`) returns `Allowed` unconditionally, ignoring both `allowed_domains` and `denied_domains`. Port the `!allowed.is_empty() || !denied.is_empty()` branch (HostFilter with `.with_denied_hosts`, `check_domain_deny` host:port-then-bare, IPv6 bracketing, `domain_deny` reason). Add `--allow-domain`/`--deny-domain` to `WhyArgs` (cli.rs ~3216; fields `allow_proxy`, `deny_proxy`) and thread to `WhyContext`/`resolve_allowed_domains`. The `denied_domains` state field already exists (`sandbox_state.rs:~46`, resolved at `why_runtime.rs:~108` via `resolve_denied_domains`).
- **#1816 ABSORB (Unix formatter):** all symbols the diff references exist in the fork formatter (`stderr_network_diagnostic`, `stderr_missing_path_diagnostic`, `stderr_likely_sandbox_diagnostics`, `path_diagnostics`, `format_follow_up_from_diagnostics` [VERIFIED counts]); it adds `has_observed_path_evidence`, a `diagnostics` param to `format_grant_help` (fork :1891 has none), `format_network_grant_help`, `format_allow_net_help_line`, and drops the bare "Next steps:" header. `diagnostic/mod.rs` compiles `formatter` only `cfg(not(windows))` -> tests run in the cross container only.
- **#1941 ADAPTED (Unix formatter + profile-save):** `profile_save_target_overlaps_protected_root` + `extract_denial_items` filter (profile_save_runtime.rs) + `add_patch_grant(.., protected_roots)` + the formatter "protected nono state" notices (`is_path_suggestion_protected`, `is_diagnostic_protected_root_blocked` do not exist in the fork). `extract_denial_items`/the selector may not exist in the fork (#1852 SKIP: `render_denial_selector` 0 hits) - port only the `add_patch_grant` + formatter hunks that have fork call sites.
- **#2047 Linux slice ADAPTED:** fork `supervisor_linux.rs:1119` rate-limits network notifications BEFORE `decide_network_notification` (denying allowed calls under load; the `AfUnixOnly` pass-through at :1100-1114 already avoids token use for non-AF_UNIX). Port `NetworkDenialThrottle{limiter,suppressed}` with `admit()`/`take_suppressed()`, remove the pre-policy `try_acquire` block, gate only `record_af_unix_ipc_denial` + `record_network_audit_denial` on `admit()`, add `flush_suppressed_network_denials` + `network_denial_event`/`push_network_audit_event` split, thread the throttle through the 3 handlers (`handle_combined_notification` :~1047, `handle_network_notification`, `handle_received_network_notification`) and flush at loop exit in `run_supervisor_loop` (Linux, ~3453). Use local default constants (rate 10/s, burst 5 = the existing `RateLimiter::new(10, 5)` at `exec_strategy.rs:~3469`); NO `NetworkDenialAuditConfig`, profile schema, or CLI flags (DEFER). The seccomp-FILE rate limiter at `supervisor_linux.rs:496` (guards prompts) STAYS.
- **#2033 / #1677:** see Q6/Q7; #2033 id slice ALREADY SAFE (fork `nono-proxy` has no `endpoint_approval_request_id` [VERIFIED grep]); `owned_children` already present in the fork (`exec_strategy.rs:3329,3338,4882`) -> orphan-reaping is ALREADY PRESENT rather than SKIP (update the disposition row). #1677 DEFER.

### Q13 - Test-host constraints

| Test | Windows host (`cargo test -p nono-sandbox-cli --bin nono ...`) | `cross test` linux-gnu container | macOS |
|------|---|---|---|
| `terminal_prompt` generic algorithm + fake console, gate/lock, source scans | yes | yes | compile-only |
| Real Windows console guard | HUMAN-UAT (no console under `cargo test`) | n/a | n/a |
| Real Unix pty guard (`openpty`) | no (not compiled) | **yes** (port upstream test) | compile-only (nix openpty works, not executed) |
| `request_ids::check_and_record` | yes | yes | compile-only |
| Windows dispatcher cap test (`exec_strategy::supervisor::capability_handler_tests::`) | yes | n/a | n/a |
| `unique_request_id` concurrency | no (`cfg(linux)`) | **yes** | no |
| `generate_request_id` concurrency (`-p nono-sandbox --lib`) | yes (Windows branch today; Linux after the cfg removal) | yes after cfg removal | compile-only |
| `suggested_flag_parts` guard, `is_shell_safe_hostname`, `query_network` | yes (pure-lexical) | yes | compile-only |
| Unix formatter (#1816/#1941), `profile_save_runtime`, PTY #1254/#1527, #2047 | **no** (modules `cfg(not(windows))`) | **yes** | compile-only |
| `socket_access_run.rs` integration | no | **silently skips** (container has no python) | macOS CI/UAT |
| core `scan_covering` / `QueryContext` | yes (`-p nono-sandbox --lib query::`, `capability::`) | yes | compile-only |

Standing host baseline: 9 Windows `--bin nono` failures (config env-lock x6, `protected_paths` x3 per memory, etc.); none of `terminal_prompt::`, `request_ids::`, `query_ext::`, `terminal_approval::` selectors overlap them. Use `-- --list` to confirm each new selector runs >= 1 test before gating.

## Common Pitfalls

### Pitfall 1: Read-only CONIN$ handle
**What goes wrong:** `FlushConsoleInputBuffer` returns 0 (access denied) so the guard "cannot arm" and every prompt denies - or worse, a swallowed error leaves queued `y\r` live. **Avoid:** open R+W; treat any Win32 failure as `Err` -> Denied (D-02). **Signs:** all Windows approvals denied with the arming-failure reason on the first live run.

### Pitfall 2: Prompt printed before the guard is armed
Today the prompt is `eprint!`ed before the tty open (terminal_approval.rs:42-62). Arm first, print second, otherwise a failure shows the operator a prompt that is already dead. Sequence in the generic fn is the contract; a fake-console order test pins it.

### Pitfall 3: Echo thread vs prompt mid-line
Child output may end mid-line; the prompt must start on a fresh line and the held output must flush AFTER the prompt (and after the guard restores mode). Track `last_byte_nl`.

### Pitfall 4: Blocking pump read (see Q9)
A flag read after `stdin.read` returns is too late. Poll, and handshake "parked" before arming.

### Pitfall 5: Consent gate semantics change
`stdin().is_terminal()` gates (`output.rs:1480`, `rollback_ui.rs:23`) become "controlling terminal exists". A redirected-stdin run with a console now PROMPTS (this is upstream's intent, `migration.rs` hunk) where it used to skip. State it in the summary; keep the stderr-is-terminal requirement for the Windows `TerminalApproval` (exists today).

### Pitfall 6: ANSI erase on legacy conhost
Upstream's `\r\x1b[2K` assumes VT output. On Windows, overwrite with `\r` + spaces + `\r` (or enable `ENABLE_VIRTUAL_TERMINAL_PROCESSING` on the output handle). Verify in HUMAN-UAT on both conhost and Windows Terminal.

### Pitfall 7: Guard canonicalization mismatch on Windows
`try_canonicalize` returns `\\?\C:\...`; stored roots are stripped. Compare after `strip_verbatim_prefix` on BOTH sides or `is_sensitive_root(\\?\C:\Users\me)` is false -> over-broad suggestion survives (this is the exact fail-open shape of CR-03 in memory).

### Pitfall 8: Adding `cfg(not(windows))`-gated code under a Windows-only gate
`overlapping_protected_root`, `suggested_flag_for_existing_target`, `suggested_flag_for_remediation`, `diagnostic::formatter`, `profile_save_runtime` are all non-Windows. A guard written inside any of them is invisible to `nono why` on Windows. The guard goes in the ungated part of `query_ext.rs`.

### Pitfall 9: Source scans reading CRLF
Scripted rewrites in text mode turn LF into CRLF and break `include_str!`/line scans (D-01). Write binary mode; the walker should also normalize `\r\n` defensively.

### Pitfall 10: Same-file wave collisions
`exec_strategy.rs`, `exec_strategy_windows/supervisor.rs`, `profile_save_runtime.rs`, `query_ext.rs` are each touched by 2-3 slices. Order the plans (below); apply the P116 rule: diff each plan's `read_first` against files modified at or after its own wave.

### Pitfall 11: `confirm` signature change ripples
Removing `default_yes` changes `profile_save_runtime::confirm`, `profile_cmd::promote_confirm`, `learn_runtime` call sites, and any test that passes `true`. grep `confirm(` first.

### Pitfall 12: Union in `nono why` on Windows
See Q12 #1638 / O2.

## Code Examples

### Windows console guard (safe wrapper; port target)
```rust
// Source: windows-sys 0.59 Win32::System::Console; semantics CITED learn.microsoft.com/windows/console/{getconsolemode,setconsolemode,flushconsoleinputbuffer}
#[cfg(windows)]
struct WindowsConsole { conin: std::fs::File, saved: Option<u32> }
#[cfg(windows)]
impl WindowsConsole {
    fn open() -> nono::Result<Self> {
        let conin = std::fs::OpenOptions::new().read(true).write(true).open(r"\\.\CONIN$")
            .map_err(nono::NonoError::Io)?;               // GENERIC_READ|GENERIC_WRITE
        Ok(Self { conin, saved: None })
    }
    fn raw(&self) -> windows_sys::Win32::Foundation::HANDLE {
        use std::os::windows::io::AsRawHandle;
        self.conin.as_raw_handle() as _
    }
}
#[cfg(windows)]
impl PromptConsole for WindowsConsole {
    fn arm(&mut self) -> nono::Result<()> {
        use windows_sys::Win32::System::Console::*;
        let mut mode: CONSOLE_MODE = 0;
        // SAFETY: handle is a live CONIN$ owned by self.conin; mode is a valid out-pointer.
        if unsafe { GetConsoleMode(self.raw(), &mut mode) } == 0 { return Err(last_os_err()); }
        let forced = (mode & !(0x0200 | 0x0008 | 0x0010)) | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT;
        // SAFETY: same handle; GENERIC_READ present.
        if unsafe { SetConsoleMode(self.raw(), forced) } == 0 { return Err(last_os_err()); }
        self.saved = Some(mode);                           // restored in Drop
        Ok(())
    }
    fn discard_pending_input(&mut self) -> nono::Result<()> {
        // SAFETY: handle has GENERIC_WRITE (opened R+W); Err => caller DENIES.
        if unsafe { windows_sys::Win32::System::Console::FlushConsoleInputBuffer(self.raw()) } == 0 { return Err(last_os_err()); }
        Ok(())
    }
    /* write_str -> eprint!/stderr; read_line -> BufReader over self.conin.try_clone()? */
}
#[cfg(windows)]
impl Drop for WindowsConsole {
    fn drop(&mut self) { if let Some(m) = self.saved { /* SAFETY: as above */ unsafe { windows_sys::Win32::System::Console::SetConsoleMode(self.raw(), m); } } }
}
```

### Upstream Unix body (Source: `git show 99d08cb2`, abridged)
```rust
fn read_consent_line_from(mut tty: File, prompt: &str, delay: Duration) -> Result<String> {
    let saved = nix::sys::termios::tcgetattr(&tty).map_err(termios_error)?;
    let _guard = TermiosRestoreGuard { tty: tty.try_clone().map_err(NonoError::Io)?, saved: saved.clone() };
    let mut t = saved; configure_line_input(&mut t);
    nix::sys::termios::tcsetattr(&tty, SetArg::TCSANOW, &t).map_err(termios_error)?;
    write!(tty, "Input enables in 1 second \u{b7} early keys ignored")?; tty.flush()?;
    std::thread::sleep(delay);
    nix::sys::termios::tcflush(&tty, FlushArg::TCIFLUSH).map_err(termios_error)?;
    write!(tty, "\r\x1b[2K{prompt}")?; tty.flush()?;
    let mut input = String::new(); BufReader::new(tty).read_line(&mut input)?; Ok(input)
}
```

### Guard predicate shape (pure, injectable)
```rust
pub(crate) struct SensitiveRoots { pub fs_roots_extra: Vec<PathBuf>, pub home: Vec<PathBuf>, pub app_data: Vec<PathBuf>, pub protected: Vec<PathBuf> }
pub(crate) fn is_over_broad_parent(parent: &Path, r: &SensitiveRoots, unresolved: bool) -> bool {
    if unresolved { return true }                           // D-17: fail closed to exact path
    let p = strip_verbatim_prefix(parent);
    is_filesystem_root(&p)                                  // components == {Prefix,RootDir} | {Prefix} | {RootDir}
        || r.home.iter().chain(&r.app_data).chain(&r.fs_roots_extra).any(|x| same_path(&p, x))
        || r.home.iter().any(|h| h.parent().is_some_and(|hp| same_path(&p, hp)))   // C:\Users
        || r.protected.iter().any(|root| path_overlaps(&p, root))                  // inside OR parent-of
}
```

## State of the Art

| Old Approach | Current Approach | When Changed | Impact |
|--------------|------------------|--------------|--------|
| Prompt reads immediately after printing | Arm mode, delay 1s, flush, then read | upstream #1863, 2026-09-11 | Type-ahead cannot confirm |
| Default-yes on profile writes | Explicit `y`/`yes` only | #1863 | `[Y/n]` removed (D-09) |
| Rate limiter ahead of policy (network seccomp) | Throttle only denial bookkeeping | upstream #2047, 2026-10-02 | Allowed calls never denied under load |
| `nono why` first-covering-cap decides | Most-specific + read/write union | upstream #1638 | Matches Landlock/Seatbelt; unverified on Windows engine |

**Deprecated/outdated in the fork:** the stale doc at `exec_strategy.rs:~3440` ("relay is paused") and the dangling `resume_terminal_after_prompt` doc link (`pty_proxy.rs:811`).

## Assumptions Log

| # | Claim | Section | Risk if Wrong |
|---|-------|---------|---------------|
| A1 | `FlushConsoleInputBuffer` on a read-only CONIN$ fails with `ERROR_ACCESS_DENIED` (docs state GENERIC_WRITE is required; errno not observed) | Q1 | Low - fix is the same (open R+W); only affects the expected error text |
| A2 | `std::fs::OpenOptions::read(true).write(true)` maps to GENERIC_READ\|GENERIC_WRITE with default sharing for `\\.\CONIN$` | Q1 | Medium - if sharing flags differ, open could fail while the child holds the console; fall back to `CreateFileW` with explicit `FILE_SHARE_READ\|FILE_SHARE_WRITE` |
| A3 | With two pending console `ReadFile`s, the older (pump) is served first | Q9 | Medium - changes whether the pump polling redesign is mandatory; resolve in HUMAN-UAT |
| A4 | `CancelSynchronousIo` can/can't cancel a pending console read (not relied on) | Q9 | Low (alternative only) |
| A5 | `Path` equality compares Windows `Normal` components case-sensitively, so `C:\USERS` != `C:\Users` lexically | Q10 | Low - the guard uses explicit `eq_ignore_ascii_case` regardless |
| A6 | `set_terminal_raw` exists in the fork's `pty_proxy.rs` (needed by `resume_terminal_after_prompt`) | Q8 | Low - grep at plan time; if absent use the fork's equivalent raw-mode entry |
| A7 | Quick-edit/insert flags remain unchanged when `ENABLE_EXTENDED_FLAGS` is omitted from `SetConsoleMode` | Q1 | Low - cosmetic if wrong |

## Open Questions

1. **O1 - D-09 `[Y/n]` -> `[y/N]` operator review** (already flagged by CONTEXT). Also note removal of the `default_yes` parameter is a wider refactor than the flip; recommend it (makes default-yes unrepresentable).
2. **O2 - #1638 union on Windows.** `WindowsFilesystemPolicy::covers_path` is single-rule; `nono why --op readwrite` union could be a fail-open diagnostic. Recommendation: absorb the core primitive, gate the CLI union arm `cfg(not(windows))`, record as WPATH carry-forward. Needs planner/operator confirmation because D-21 says plain ABSORB.
3. **O3 - existing-target echo.** `suggested_flag_for_existing_target` (Unix formatter) can echo `--write <home>` when the user's own cap is home. Guard it (class rule) or leave as echo of an explicit user grant? Recommend guard: when the target is a sensitive root, print "narrow the existing broad grant" instead of a flag.
4. **O4 - core-lib `--allow {parent}` hints** (`nono/src/sandbox/windows.rs:2619/2639`). Not in CONTEXT; falls under APPR-04 + D-04. Recommend: add a policy-free structural `is_filesystem_root` check in the core fn (drive/UNC root has no policy content) and suggest `--read-file <exe>` (read is what coverage checks: `covers_path(.., Read)`) when the parent is a root; change `--allow` to `--read` (least privilege) for the non-root case, and update the test at `windows.rs:~4685`. Needs operator OK because it changes a core-lib error string.
5. **O5 - #1527 `prepare_parent_output_area`** skipped (dependency f782ddcd not absorbed). Acceptable? Residual: stale partial-line artifacts after prompt on Unix; HUMAN-UAT visual check.
6. **O6 - win `seen_request_ids` insert before token check** keeps Unix parity; moving it after would stop unauthenticated peers consuming slots. Parity recommended; documented.

## Environment Availability

| Dependency | Required By | Available | Version | Fallback |
|------------|------------|-----------|---------|----------|
| rustc/cargo | all | yes | 1.98.1 | - |
| `cross` + Docker | linux-gnu clippy/tests | yes (daemon must be running: `docker info` must show a Server) | cross 0.2.5, Docker 29.7.2 client | none acceptable; stopped daemon is not a PARTIAL reason |
| `cargo-zigbuild` + zig | apple-darwin clippy | yes (`SDKROOT` unset) | installed | - |
| Python | host-side scripted rewrites | yes (3.12; `python3` is a Store stub - use `python`) | 3.12.10 | write binary mode |
| real Windows console | live type-ahead / pump / residual UAT | operator-only | - | HUMAN-UAT |
| `make` | - | no | - | run the individual cargo commands |
| `slopcheck` | - | not needed | - | - |

**Missing with no fallback:** none for planning. **Reminder:** `socket_access_run.rs` skips in the container (no python) - do not cite it as proof.

## Validation Architecture

### Test Framework
| Property | Value |
|----------|-------|
| Framework | Rust built-in test harness (`cargo test`), `tempfile`, `proptest` available |
| Config file | none (workspace `Cargo.toml`, `clippy.toml` disallows `env::set_var` - use `test_env::EnvVarGuard`) |
| Quick run command | `cargo test -p nono-sandbox-cli --bin nono <module>::tests::` |
| Full suite command | `cargo test --workspace --all-targets --no-fail-fast` (capture ONCE to a file; plain `cargo test --workspace` is fail-fast and never reaches integration targets) |

### Phase Requirements -> Test Map

| Req | Behavior | Test (planned name) | Selector | Runs where | RED on pre-change |
|-----|----------|---------------------|----------|-----------|-------------------|
| APPR-01 | Queued `y\r\n` before arming yields Denied/not-confirm | `terminal_prompt::tests::queued_yes_before_arm_is_discarded` (FakeConsole: pre-queued input, flush clears it, read returns fresh line) | `cargo test -p nono-sandbox-cli --bin nono terminal_prompt::tests::queued_yes` | Windows host + cross | yes: module/seam absent; also `terminal_approval` characterization that today's read path has no flush |
| APPR-01 | Order: arm -> notice -> sleep -> flush -> prompt -> read -> restore | `terminal_prompt::tests::event_order_is_pinned` | `... terminal_prompt::tests::event_order` | host + cross | yes (new); perturb: swap flush/sleep or drop flush -> assertion fails |
| APPR-01 | Any arm/flush failure => Denied, no read | `terminal_prompt::tests::arm_failure_denies_without_reading`, `flush_failure_denies` | `... terminal_prompt::tests::.._denies` | host + cross | yes; perturb: `?` -> `let _ =` on flush |
| APPR-01 | Mode restored on every exit incl. panic | `terminal_prompt::tests::mode_restored_on_error_and_panic` | `... restored_on` | host + cross | yes |
| APPR-01 | Real pty: early `y\n` discarded, fresh `n` read | ported `consent_reader_discards_early_input_and_accepts_fresh_response` | `cross test -p nono-sandbox-cli --bin nono terminal_prompt::tests::consent_reader_discards` | cross linux-gnu | yes (new fn) |
| APPR-01 | No consent prompt reads stdin/tty/CONIN$ outside helper; no `[Y/n]` | `terminal_prompt::tests::consent_prompts_route_through_helper` | `... consent_prompts_route` | host (+cross) | **yes: fails today on output.rs/rollback_ui.rs/learn_runtime.rs/profile_save_runtime.rs/terminal_approval.rs**; perturb: add `stdin().read_line` in an unlisted file |
| APPR-01 | Explicit-yes only (empty/other => false) | `terminal_prompt::tests::affirmative_requires_explicit_yes`, `profile_save` `confirm` empty=>false (cross) | `... affirmative` | host / cross | yes for confirm (today empty=>default_yes) |
| APPR-01 | Windows no-console denial text preserved | `terminal_approval::tests::windows_no_console_denies_gracefully` (existing) | `cargo test -p nono-sandbox-cli --bin nono terminal_approval::tests::windows_no_console` | host | ALREADY SAFE characterization (RED exception) |
| APPR-01 | Live Windows type-ahead; live Unix | HUMAN-UAT items | - | operator | n/a |
| APPR-02 | 128-bit ids unique across N threads x M calls | `supervisor::aipc_sdk::tests::request_ids_unique_under_concurrency` | `cargo test -p nono-sandbox --lib supervisor::aipc_sdk::tests::request_ids_unique` | host (Windows branch) + cross after cfg removal | ALREADY SAFE characterization (RED exception); perturb: constant id -> fails |
| APPR-02 | `unique_request_id` unique under concurrency | `exec_strategy::tests::unique_request_id_unique_under_concurrency` | `cross test -p nono-sandbox-cli --bin nono unique_request_id` | cross linux-gnu | ALREADY SAFE characterization; perturb: drop counter -> collisions |
| APPR-02 | Replay cache: dup denied, cap denies new, no insert at cap | `request_ids::tests::{duplicate_denied,cap_denies_new_without_insert}` | `cargo test -p nono-sandbox-cli --bin nono request_ids::tests::` | host + cross | yes (module new; Windows currently unbounded) |
| APPR-02 | Windows dispatcher honours cap | `exec_strategy::supervisor::capability_handler_tests::replay_cache_cap_denies` | `cargo test -p nono-sandbox-cli --bin nono exec_strategy::supervisor::capability_handler_tests::replay_cache` | host | yes (no cap today) |
| APPR-02 | One constant across platforms (mirror) | `request_ids::tests::dispatchers_use_shared_helper` (scan) | `... dispatchers_use_shared` | host + cross | yes (two private paths today) |
| APPR-02 | url id not pid-derived | `open_url_runtime` request id differs per call (cross) or core `generate_request_id` test | `cross test -p nono-sandbox-cli --bin nono open_url` / host core test | cross + host | yes |
| APPR-03 | Echo holds output during prompt, flushes after, bounded, notice on overflow, newline on mid-line | `terminal_prompt::tests::output_gate_*` (Vec sink) | `... output_gate` | host | yes (module new) + scan: `start_logging` has no raw `stdout.write_all` (RED today) |
| APPR-03 | Prompts serialized | `terminal_prompt::tests::prompts_do_not_interleave` | `... prompts_do_not_interleave` | host + cross | yes |
| APPR-03 | Pump parks while prompt active | `exec_strategy::supervisor::...pump_parks_during_prompt` (pure gate logic, no console) | `...pump_parks` | host | yes |
| APPR-03 | Unix: pause drains pending output, resume re-enters raw, no-op without terminal client; approval helper pauses/resumes | `pty_proxy::tests::{resume_terminal_after_prompt_is_noop_without_terminal_client,relay_ready_master_output_once_*}` + `exec_strategy::tests::approval_pauses_relay` | `cross test -p nono-sandbox-cli --bin nono pty_proxy::tests::relay_ready` | cross linux-gnu | yes (symbols absent) |
| APPR-03 | Live shared-console residual, NoPty shell prompt, Unix visual | HUMAN-UAT | - | operator | n/a |
| APPR-04 | Missing `C:\x.txt` => exact path, not `C:\`; `%USERPROFILE%\newfile` not home; `C:\Users\x` not `C:\Users` | `query_ext::tests::{suggested_flag_drive_root,..home..,..users_parent..}` (injected roots) | `cargo test -p nono-sandbox-cli --bin nono query_ext::tests::suggested_flag_` | host + cross | **yes - these 3 are the CONTEXT RED tests** |
| APPR-04 | UNC share root, AppData, protected-root parent/child, nested project still widens, unresolved roots => exact | same module | `... query_ext::tests::guard_` | host | yes |
| APPR-04 | Every suggestion site routes through guard | `query_ext::tests::suggestion_sites_are_guarded` (scan allowlist, incl. core `windows.rs` hints) | `... suggestion_sites` | host | yes (`windows.rs` + unguarded sites) |
| APPR-04 | Core `GrantPath` remediation exact | `nono::diagnostic::codes::tests::grant_path_remediation_is_exact_denial_path` | `cargo test -p nono-sandbox --lib diagnostic::codes::tests::grant_path` | host | ALREADY SAFE characterization |
| APPR-04 | Unsafe hostnames get no suggestion | `query_ext::tests::{shell_safe_hostname_*, allow_domain_suggestion_omitted_for_unsafe}` | `... shell_safe` | host | yes |
| APPR-04 | #1554 unknown network_profile is an error | `why_runtime::tests::unknown_network_profile_is_an_error` | `cargo test -p nono-sandbox-cli --bin nono why_runtime::tests::unknown_network` | host | yes (swallowed today) |
| APPR-04 | #1556 `deny_paths` roundtrip + `filesystem_deny` | `sandbox_state::tests::*deny_paths*`, `why_runtime::tests::matching_deny_path_*` | `... sandbox_state::tests::deny_paths` | host | yes |
| APPR-04 | #1638 union + most-specific | `nono` `query::tests::{...two_separate_grants,...most_specific}` + CLI `query_ext::tests::readwrite_union` (Unix) | `cargo test -p nono-sandbox --lib query::tests::` | host + cross | yes |
| APPR-04 | #1751 AllowAll honours deny; `why --deny-domain` | `query_ext::tests::allow_all_honours_denied_domains` | `... allow_all_honours` | host | yes (unconditional Allowed today) |
| APPR-04 | #1816 evidence gating; #1941 protected-root notices | `diagnostic::formatter::tests::*` | `cross test -p nono-sandbox-cli --bin nono diagnostic::formatter::tests::` | cross only | yes |
| APPR-04 | #2047: allowed network call never denied under load; denial audit throttled + summary | `supervisor_linux::tests::network_denial_throttle_*` | `cross test ... network_denial_throttle` | cross linux-gnu | yes |
| gate | no regression | `cargo test --workspace --all-targets --no-fail-fast`; cross clippy x2; `cargo fmt --check` | see D-01 | host + cross | - |

Perturbation protocol: one scratch edit located by symbol, named selector run (`running N tests`, N>=1, red names captured), `git checkout -- <file>`, `git diff --quiet -- crates/`; sequential; no edits during a run (format: `124-PERTURBATION-EVIDENCE.md`). ALREADY SAFE rows get a perturbation that proves the test CAN fail (e.g. constant id).

### Sampling Rate
- **Per task commit:** the touched module's selector (`terminal_prompt::tests::`, `request_ids::tests::`, `query_ext::tests::`, ...)
- **Per wave merge:** `cargo test -p nono-sandbox-cli --bin nono` + `cargo test -p nono-sandbox --lib`; for Unix-touching waves also `cross test` and both cross clippy gates
- **Phase gate:** `cargo test --workspace --all-targets --no-fail-fast` captured once; failures must equal the 9-name baseline; then `/gsd-verify-work`

### Wave 0 Gaps
- [ ] `crates/nono-cli/src/terminal_prompt.rs` (+ `mod terminal_prompt;` in main.rs, ungated) with FakeConsole and the whole-tree scan
- [ ] `crates/nono-cli/src/request_ids.rs`
- [ ] `PromptConsole` fake with queued-input model (queue drained by `discard_pending_input`)
- [ ] `125-APPR-DISPOSITIONS.md` skeleton (rows for all 17 PRs/commits; add the O4 core-lib row)
- [ ] `125-PERTURBATION-EVIDENCE.md` + `125-HUMAN-UAT.md` skeletons (UAT items: Windows live type-ahead on conhost AND Windows Terminal; shared-console residual; NoPty `nono shell` prompt with pump; Unix live; Unix visual partial-line)

## Security Domain

### Applicable ASVS Categories
| ASVS Category | Applies | Standard Control |
|---------------|---------|-----------------|
| V2 Authentication | no | - |
| V3 Session Management | yes (session token + replay set on the cap pipe) | existing constant-time token check + the bounded replay cache (D-12b) |
| V4 Access Control | yes | explicit-yes consent, fail-secure denial on guard failure (D-02), least-privilege suggestions (D-16) |
| V5 Input Validation | yes | `sanitize_for_terminal` (existing), `is_shell_safe_hostname`, component-wise path comparison, `Prefix` classification |
| V6 Cryptography | yes (ids) | `getrandom` CSPRNG only; never hand-rolled |

### Known Threat Patterns
| Pattern | STRIDE | Standard Mitigation |
|---------|--------|---------------------|
| Type-ahead / queued-keystroke consent forgery (agent or earlier typing answers a prompt) | Spoofing / Elevation | arm -> delay -> flush -> read; explicit `y`/`yes`; Err => Deny |
| Child writes `y\r` into the shared console during the prompt (BrokerLaunch/direct) | Spoofing | **documented residual** (D-14c, HUMAN-UAT); not mitigated by flush alone |
| Replay of a captured approval id / cache exhaustion | Tampering / DoS | bounded set, deny when full (never accept unchecked) |
| Terminal escape injection through paths/hosts into the prompt or suggestion | Tampering | `sanitize_for_terminal`, `sanitize_for_diagnostic` |
| Shell injection through a copy-pasted `--allow-domain` suggestion | Elevation | strict hostname alphabet; path suffix check; no suggestion otherwise |
| Over-broad copy-paste grant (`C:\`, `%USERPROFILE%`, `C:\Users`, AppData, UNC root) | Elevation | `is_sensitive_root` incl. verbatim-strip + case-insensitive component compare; core-lib hint sites (O4) |
| Env-var poisoning (`HOME`, `USERPROFILE`, `APPDATA`, `XDG_*`) to defeat the guard | Tampering | additive-union roots, known-folder APIs, empty set fails closed |
| Console mode left altered after panic/error | DoS | RAII restore on Drop |

## Recommended Plan / Wave Decomposition (by CLASS, D-04)

File-collision map: `profile_save_runtime.rs` (A, E2, F2), `query_ext.rs` (E1, F1), `exec_strategy.rs` (B, C, F2), `exec_strategy_windows/supervisor.rs` (B, D), `supervisor_linux.rs` (C, F2), `output.rs`/`rollback_ui.rs`/`learn_runtime.rs`/`terminal_approval.rs` (A only).

| Wave | Plan | Class / scope | Files | Gate notes |
|------|------|---------------|-------|-----------|
| 0 | W0 | skeletons: dispositions doc, evidence/UAT docs, empty `terminal_prompt.rs`/`request_ids.rs` registered in main.rs | docs + 2 new files | host |
| 1 | A | **Consent-prompt class (APPR-01)**: `terminal_prompt` trait+algorithm+Windows impl+Unix impl+fake; migrate all 5 consent sites; delete dead `profile_cmd` Windows branch; drop `default_yes`; whole-tree scan; Unix openpty test | terminal_prompt.rs, terminal_approval.rs, output.rs, rollback_ui.rs, learn_runtime.rs, profile_save_runtime.rs, profile_cmd.rs, exec_strategy.rs (test import only), main.rs | cross clippy BOTH (profile_save_runtime, cfg unix); HUMAN-UAT live |
| 1 | E1 | **Suggestion-site class core (APPR-04)**: `is_sensitive_root`/`SensitiveRoots`, guarded `suggested_flag_parts` (+ file-flag rule), `is_shell_safe_hostname` on 3 domain sites, #1941 primitive port, core `windows.rs` hint sites (O4), enumeration scan, `GrantPath` characterization | query_ext.rs, protected_paths.rs, nono/src/sandbox/windows.rs, nono/src/diagnostic/codes.rs (test only) | host; cross clippy (protected_paths touched; query_ext has cfg-gated fns) |
| 2 | B | **Request-id class (APPR-02)**: `request_ids`, both dispatchers, pub `generate_request_id`, `open_url_runtime`, concurrency tests, mirror scan | request_ids.rs, exec_strategy.rs, exec_strategy_windows/supervisor.rs, open_url_runtime.rs, nono aipc_sdk.rs/supervisor mod | cross clippy BOTH |
| 2 | F1 | **`why` fidelity bundle**: #1554, #1556, #1638 (core + CLI, O2 gating), #1751 remainder + `why --allow/--deny-domain` | why_runtime.rs, sandbox_state.rs, execution_runtime.rs, cli.rs, query_ext.rs (after E1), nono capability.rs/query.rs/lib.rs | `--workspace --all-targets` (bindings/c); cross clippy (query.rs shared) |
| 3 | D | **Windows output/input arbitration (APPR-03)**: OutputGate, PromptSession lock, `start_logging` routing, polling stdin pump | terminal_prompt.rs (gate), exec_strategy_windows/supervisor.rs (after B) | host; HUMAN-UAT |
| 3 | C | **Unix PTY approval handoff (APPR-03)**: #1254 + #1527 ADAPTED, `startup_prompt` resume | pty_proxy.rs, exec_strategy.rs (after B), supervisor_linux.rs (state struct), startup_prompt.rs | cross clippy BOTH; cross tests |
| 4 | F2 | **Unix diagnostics/seccomp**: #1816, #1941 formatter/profile-save slice, #2047 Linux throttle | formatter.rs, profile_save_runtime.rs (after A), supervisor_linux.rs + exec_strategy.rs (after C) | cross clippy BOTH; cross tests |
| 5 | Close | dispositions finalized, perturbation evidence, `--workspace --all-targets --no-fail-fast` capture, HUMAN-UAT, summary flags D-09/O2/O3/O4 | docs | - |

Waves 1-3 plans within a wave have disjoint `files_modified` (B/F1: only `query_ext.rs` after E1; D/C: `supervisor.rs` vs `pty_proxy.rs`; both need B first for `exec_strategy*`). Dependencies are READ-before-WRITE checked: D reads the gate API created in A (hence D in wave 3, not 1).

## Sources

### Primary (HIGH confidence)
- Codebase symbol reads (file:line cited inline) - nono-cli, nono, bindings/c
- `git show` of upstream 99d08cb2, 2f3d3440, c99f97be, 46db3ffb, 1baf56af, 172d3358, dbb601f3, 1678d8fc, 00b4086f, cdf02fc9, 663ee004, 26c27d7f, daf8dd94, 01f7feea, 7a98f3e8 (local `upstream/main`)
- [FlushConsoleInputBuffer](https://learn.microsoft.com/en-us/windows/console/flushconsoleinputbuffer), [GetConsoleMode](https://learn.microsoft.com/en-us/windows/console/getconsolemode), [SetConsoleMode](https://learn.microsoft.com/en-us/windows/console/setconsolemode), [Console Handles](https://learn.microsoft.com/en-us/windows/console/console-handles)
- `~/.cargo/registry/src/*/windows-sys-0.59*` and `dirs-sys-0.5.0` source

### Secondary (MEDIUM)
- Prior-phase artifacts: 119-03-SUMMARY (relay removal), 124-PERTURBATION-EVIDENCE (format), memory notes (baseline failures, cross-target runbook)

### Tertiary (LOW)
- None used for recommendations; console reader arbitration (A3) is explicitly ASSUMED.

## Metadata

**Confidence breakdown:**
- Standard stack: HIGH - no new deps; features verified enabled
- Architecture: MEDIUM-HIGH - helper/seam design follows proven upstream shape; Windows pump polling is the least certain part
- Pitfalls: HIGH for code-fact pitfalls, MEDIUM for console behaviours
- Upstream hunk mapping: HIGH (diffs read; fork symbols grepped), except #1816/#1941 formatter hunks mapped by symbol presence not by full diff application

**Research date:** 2026-10-19
**Valid until:** 2026-11-18 (fork code stable; re-check `upstream/main` drift before absorbing #1254/#1527)
