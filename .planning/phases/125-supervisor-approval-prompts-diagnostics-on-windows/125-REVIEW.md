---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
reviewed: 2026-10-20T12:00:00Z
depth: standard
files_reviewed: 33
files_reviewed_list:
  - crates/nono-cli/src/cli.rs
  - crates/nono-cli/src/diagnostic/formatter.rs
  - crates/nono-cli/src/exec_strategy.rs
  - crates/nono-cli/src/exec_strategy/supervisor_linux.rs
  - crates/nono-cli/src/exec_strategy_windows/supervisor.rs
  - crates/nono-cli/src/execution_runtime.rs
  - crates/nono-cli/src/launch_runtime.rs
  - crates/nono-cli/src/learn_runtime.rs
  - crates/nono-cli/src/main.rs
  - crates/nono-cli/src/open_url_runtime.rs
  - crates/nono-cli/src/output.rs
  - crates/nono-cli/src/profile_cmd.rs
  - crates/nono-cli/src/profile_save_runtime.rs
  - crates/nono-cli/src/protected_paths.rs
  - crates/nono-cli/src/proxy_runtime.rs
  - crates/nono-cli/src/pty_proxy.rs
  - crates/nono-cli/src/query_ext.rs
  - crates/nono-cli/src/request_ids.rs
  - crates/nono-cli/src/rollback_ui.rs
  - crates/nono-cli/src/sandbox_prepare.rs
  - crates/nono-cli/src/sandbox_state.rs
  - crates/nono-cli/src/startup_prompt.rs
  - crates/nono-cli/src/terminal_approval.rs
  - crates/nono-cli/src/terminal_prompt.rs
  - crates/nono-cli/src/why_runtime.rs
  - crates/nono-cli/tests/socket_access_run.rs
  - crates/nono/src/capability.rs
  - crates/nono/src/diagnostic/codes.rs
  - crates/nono/src/lib.rs
  - crates/nono/src/query.rs
  - crates/nono/src/sandbox/windows.rs
  - crates/nono/src/supervisor/aipc_sdk.rs
  - crates/nono/src/supervisor/mod.rs
findings:
  critical: 3
  warning: 6
  info: 6
  total: 15
status: issues_found
---

# Phase 125: Code Review Report

**Reviewed:** 2026-10-20T12:00:00Z
**Depth:** standard (diff `7b995cf3..HEAD`, hunks plus surrounding context)
**Files Reviewed:** 33
**Status:** issues_found

## Summary

The consent-prompt core (`terminal_prompt::run_consent_prompt`) is sound as an algorithm. Every step propagates its error. The console mode is restored by Drop on error and on panic. A failed arm or flush never reaches `read_line`. Only an explicit `y`/`yes` grants. I found no path where an error from the guard turns into a grant. Every caller maps `Err` to deny or abort (`terminal_approval.rs`, `output.rs:1511`, `rollback_ui.rs:46`, `learn_runtime.rs:64`, `profile_cmd.rs:416`). The replay cache fails closed when full. The #2047 throttle never touches the enforcement decision.

The serious defects are in the diagnostic and suggestion surface, and in one threat the type-ahead guard does not model:

1. `nono why` now reports **DENIED** for `filesystem.deny` rules that the Windows engine does not enforce at all. This is the dangerous direction: false assurance. It is new in this phase (#1556 absorb).
2. The D-16 sensitive-root guard compares paths without resolving them. A `..` component or a symlink in a parent path bypasses it, and the formatter and profile-save feed it paths taken from the child's own stderr.
3. On the Windows shared-console arms, the guard only removes input queued before the flush. A child attached to the same console may be able to inject `y\r` after the flush. This needs a live check.

The Windows polling stdin pump has a permanent-stall failure mode (WR-01), and it fails closed into denying every approval when it is blocked (WR-02).

Orchestrator concerns, classified:

| # | Concern | Classification |
|---|---------|----------------|
| 1 | `matching_deny_path` case/verbatim miss leads to ALLOWED | **Refuted as fail-open on Windows; superseded by CR-01.** Windows does not enforce deny paths, so a missed match falls through to the allow-list answer, which is the truthful one. The real defect is that a *hit* reports DENIED. See IN-01 and CR-01. |
| 2 | Windows polling pump | **Confirmed defects (WR-01, WR-02).** It can stall permanently (512-record window). It gives no echo while typing. Raw-mode and single-key children regress. A blocked pump denies every later approval. The pump itself never leaks the operator's answer to the child. The shared-console residual is separate (CR-03). |
| 3 | `suggested_flag_for_hint` fallback and the network term | **Partly confirmed (WR-03, IN-03).** The `suggested_flag_for_path` fallback is guarded, but `--allow-cwd` is not. The network term prints only the generic `--allow-net`, gated on evidence. The `..` bypass (CR-02) reaches every fallback. |
| 4 | #2047 rate limit removed | **Confirmed safe for enforcement (IN-02).** A throttled denial still returns `DenyEacces`. The trade-offs are in IN-02. |
| 5 | learn `unwrap_or(false)` / Windows promote | **Safe (IN-04).** An error denies. The Windows promote path is fully guarded (session, then arm, flush, restore). Two minor clarity issues remain. |
| 6 | Request-id cap / D-29 ordering | **Fail-closed and acceptable for security, but an availability defect (WR-05).** The only peer that can burn ids is the session's own child, which denies itself. A legitimate long-running session hard-fails after 4096 requests. |

## Critical Issues

### CR-01: `nono why` reports DENIED for deny rules the Windows engine does not enforce

**File:** `crates/nono-cli/src/why_runtime.rs:247`, `:291-319`. Related: `crates/nono-cli/src/policy.rs:1339-1358`, `crates/nono-cli/src/execution_runtime.rs:208-214`, `crates/nono-cli/src/sandbox_state.rs:47-53`
**Issue:** The #1556 absorb added a deny short-circuit ahead of `query_path`:
```rust
match deny_verdict(path, &ctx.deny_paths) {
    Some(denied) => denied,          // "Path is covered by filesystem.deny rule"
    None => query_path(path, op, &ctx.caps, &ctx.overridden_paths)?,
}
```
That short-circuit encodes Seatbelt semantics (deny-within-allow). The fork's own `validate_deny_overlaps` doc (`policy.rs:1347-1352`) says: *"On Windows this is also a no-op today... `CapabilitySet` does not yet carry deny paths into `Sandbox::apply`... do not rely on `add_deny_access` to carve a sensitive child path out of a broader Windows allow grant."*

On Windows, a deny path under an allowed directory is therefore **readable and writable by the agent**. Yet `nono why --self --path <denied child>` and `nono why --profile X --path ...` now answer DENIED with `policy_source: filesystem.deny`. An operator who checks whether a secret such as `%USERPROFILE%\proj\.env` is protected gets a false "protected" answer.

Linux has a narrower version of the same gap. `validate_deny_overlaps` (`policy.rs:1368`) skips `deny == cap.resolved` and file caps, so a deny path equal to an allowed directory starts up, is not enforced by Landlock, and is still reported DENIED. This is the fail-open diagnostic direction that D-25 itself treats as disqualifying.
**Fix:** Claim a deny only where the engine enforces it. Otherwise report the allow-list verdict and annotate it:
```rust
let verdict = query_path(path, op, &ctx.caps, &ctx.overridden_paths)?;
#[cfg(target_os = "macos")]
if let Some(denied) = deny_verdict(path, &ctx.deny_paths) {
    return print(denied);
}
#[cfg(not(target_os = "macos"))]
if let (QueryResult::Allowed { .. }, Some(rule)) = (&verdict, matching_deny_path(path, &ctx.deny_paths)) {
    // annotate: "a filesystem.deny rule names this path but is NOT enforced on this platform"
}
```
Add a Windows test where an allowed parent plus a deny child yields ALLOWED with the not-enforced annotation, and a perturbation row.

### CR-02: Sensitive-root guard bypassed by `..` or symlinks in child-controlled hint paths

**File:** `crates/nono-cli/src/query_ext.rs:870-905` (`is_over_broad_parent`), `:813-825` (`normalized_components`), `:1013-1036`. Callers: `crates/nono-cli/src/diagnostic/formatter.rs:2058-2066`, `crates/nono-cli/src/profile_save_runtime.rs:623`. Source of paths: `formatter.rs:150-236` (`analyze_error_output`).
**Issue:** D-16 requires the comparison to canonicalize, but `is_over_broad_parent` works on the raw parent:
- It only strips the verbatim prefix.
- `normalized_components` keeps `ParentDir` (`..`) as an ordinary component.
- `is_filesystem_root_path` returns false on `ParentDir`.
- No symlink resolution happens.

The paths come from `analyze_error_output`, which parses the **sandboxed child's stderr**. Those paths are not canonicalized before `suggested_flag_for_hint` (formatter) and `add_patch_grant` (profile-save) call `suggested_flag_parts`. For example, the child prints:

```
open /home/u/.config/gh/../newfile: Permission denied
```

- `path.exists()` is false, so the guard takes the parent branch with parent `/home/u/.config/gh/..`.
- The component compare against the AppData root `/home/u/.config` fails (5 components against 4).
- The protected-root check canonicalizes (`resolve_path`) but only knows `~/.nono` and `~/.local/state/nono`, so it does not fire.
- The result is `Try: --write /home/u/.config/gh/..`, and profile-save records the same target. Grants are canonicalized at load, so the saved profile grants write on all of `~/.config`. That includes `~/.config/nono` (user profiles, the `resolve_user_config_dir` root the guard was meant to protect), which lets the agent rewrite its own future policy.

A symlink the child creates in a writable workspace (`ws/l -> ~/.config`, then `ws/l/new`) gives the same result. Home, `/` and `~/.local` are only caught incidentally, through containment of the protected roots. XDG config/data/cache and macOS `~/Library/...` are not caught. Success criterion 3 ("never propose home/AppData") is defeated by input the agent controls.
**Fix:** Resolve before classifying, on both sides, and make the suggestion use the resolved form:
```rust
pub(crate) fn suggested_flag_parts(path: &Path, requested: AccessMode) -> (&'static str, PathBuf) {
    let resolved = strip_verbatim_prefix(&nono::try_canonicalize(path)); // resolves `..` and symlinks of existing ancestors
    // ...classify and suggest on `resolved`, never on the raw input
}
```
Also reject any remaining `Component::ParentDir` in `is_over_broad_parent`, which fails closed toward the exact path. Add tests for `<home>/.config/x/../new` and a symlinked parent, with perturbation rows.

### CR-03: Shared-console arms: the child can inject the consent answer after the flush (unverified, needs live check)

**File:** `crates/nono-cli/src/terminal_prompt.rs:98-114`, `:495-511`. Residual comment: `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:2481-2492`
**Issue:** The guard discards input queued *before* the flush. It assumes everything that arrives *after* the flush is the operator typing. On the BrokerLaunch and direct arms (and on NoPty, if the child stays attached to the console; no `CREATE_NO_WINDOW`/`DETACHED_PROCESS` appears in the launch paths), the confined child shares the supervisor's console input buffer. Once it has a `CONIN$` handle with `GENERIC_WRITE`, a process can call `WriteConsoleInputW` to queue `y`, `\r` key events. This is the Windows analogue of `TIOCSTI`.

A child that issues a capability request and then injects `y\r` every few milliseconds lands keystrokes after `FlushConsoleInputBuffer`. `WindowsConsole::read_line` then returns `"y\r\n"`, and the request is approved without operator consent.

A related case: a child that switches the shared console out of `ENABLE_LINE_INPUT` after `arm()` makes a single injected or typed `y` complete the read. Nothing re-checks the mode before reading.

The phase records the opposite direction (operator keystrokes reaching the child) as residual D-14c. Child-to-prompt injection is not recorded anywhere, and no test or HUMAN-UAT item covers it. The pre-phase code had the same exposure, so this is not a regression, but it is the most direct consent-forgery path on Windows and the guard does not close it. I could not prove or disprove on this host that `WriteConsoleInputW` succeeds from the Low-IL / AppContainer / restricted token.
**Fix:**
- (a) Add a HUMAN-UAT or dark-factory probe: run a confined child that calls `WriteConsoleInputW("y\r")` in a loop during an approval, and record the outcome.
- (b) If injection works: on shared-console arms, either deny interactive approvals (fail secure) or move the prompt to a console the child is not attached to. The cleanest form is to spawn the child with `CREATE_NO_WINDOW` or under its own pseudo-console.
- (c) In every case, re-read the console mode right before `read_line`, and deny if `ENABLE_LINE_INPUT` was cleared.

Until (a) is done, record this as an explicit open residual in 125-APPR-DISPOSITIONS.md.

## Warnings

### WR-01: Windows polling pump can stall child stdin permanently, gives no echo, and breaks raw-mode input

**File:** `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:2502`, `:2529-2545`
**Issue:**
- (a) The pump reads only when a key-down CR appears among the first `MAX_PEEK = 512` records, and it never consumes records otherwise. Each typed character costs two records (key down and key up). `FOCUS_EVENT`/`MENU_EVENT` records are always queued, and mouse and window events are queued in those modes. So a line of more than about 255 characters, or enough accumulated focus or other non-key events, pushes the CR past record 512. The pump then sleeps-and-continues forever: the handle stays signalled, `ready` stays false, and the queue never drains. Child stdin is wedged for the rest of the session.
- (b) Line-mode echo happens only while a `ReadConsole` is pending. Characters sit unechoed in the buffer until Enter, so the user types blind. This is a UX regression against the old blocking pump.
- (c) If the console is not in line mode, the old pump forwarded each key, and the new one forwards nothing until a CR. This is the "single-keystroke stall".

None of these grant anything. Input is lost or never delivered.
**Fix:** Use `GetNumberOfConsoleInputEvents` and peek all records (or loop over chunks). If no CR is queued and non-key records sit at the head, consume them with `ReadConsoleInputW` so they cannot accumulate. Document (b) and (c) in the pump doc comment and in HUMAN-UAT, or forward non-line-mode input once the queue holds any key event.

### WR-02: A blocked pump fails closed but silently denies every later approval

**File:** `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:2549-2556`; `crates/nono-cli/src/terminal_prompt.rs:136`, `:331-353`
**Issue:** The pump acknowledges parking only at the top of its loop.
- If `child_stdin.write_all` blocks (the child is not draining its stdin pipe), the pump can no longer acknowledge. Every `PromptSession::begin` then times out after 500 ms and the request is denied.
- `stdin.read` can also block indefinitely if another reader on the same console (the shared-console child) consumes the peeked line between `PeekConsoleInputW` and `read`. In that state the pump also holds a pending console read that competes with the prompt.

The 500 ms timeout keeps both cases fail-closed. But the user sees "No console available for interactive approval", which hides the real cause, and there is no recovery for the rest of the session.
**Fix:** Write to the child with a bounded or overlapped write, or use a separate writer thread with a channel, so the pump loop always returns to the park check. Log a specific "stdin pump did not park" reason instead of the generic console message (the reason string exists at `terminal_prompt.rs:349`, but `terminal_approval.rs` replaces it).

### WR-03: The existing-target branch and the `--allow-cwd` fallback skip the sensitive-root class rule

**File:** `crates/nono-cli/src/query_ext.rs:1009-1011`, `:1038-1041`; `crates/nono-cli/src/diagnostic/formatter.rs:2060-2062`; `crates/nono-cli/src/profile_save_runtime.rs:623`
**Issue:** D-04 requires the same rule at every suggestion site, but two paths skip it:
- `suggested_flag_parts` returns early for an existing target, with `SensitiveRoots::default()` and no guard. So a denial on an existing sensitive directory produces `--read ~/.config` or `--read ~/.local/share`, and profile-save records it. Only directories that contain a protected root are refused. D-26 applies the guard to `suggested_flag_for_existing_target`, but not here.
- `suggested_flag_for_hint` returns `--allow-cwd` whenever the hint is under an ungranted CWD, without checking whether the CWD is home, a root, or AppData. When the CWD is `$HOME`, the startup protected-root validation happens to reject it. When the CWD is `~/.config` or `~/.cache`, it does not.
**Fix:** Run `is_over_broad_parent` on the existing target as well. When it fires, emit the narrow-grant message instead of a flag. In the formatter, gate `--allow-cwd` on `!is_over_broad_grant_target(current_dir)`. Extend `suggestion_sites_are_guarded` to cover both branches.

### WR-04: `why --self` merges hypothetical `--allow-domain`/`--deny-domain` into the live sandbox state

**File:** `crates/nono-cli/src/why_runtime.rs:126-138`; `crates/nono-cli/src/query_ext.rs` (`AllowAll` arm, `query_network`)
**Issue:** `--self` is meant to report what the running sandbox enforces, and it ignores the other context flags (`--allow`, `--read`, ...). The new domain flags, however, are merged into the persisted allow and deny lists. `nono why --self --host evil.com --allow-domain evil.com` therefore reports `proxy_allowed` while the live proxy blocks the host.

Separately, the absorbed #1751 `AllowAll` arm evaluates a deny-only list as "allow everything except". The fork rejects that configuration outright (ADR-108, `sandbox_prepare::validate_deny_domain_requires_allow_domain`). So `why --deny-domain x --host y` answers ALLOWED or DENIED for a configuration `nono run` refuses to start.
**Fix:** Mark `allow_proxy`/`deny_proxy` `conflicts_with = "self_query"`. In the non-`--self` branches, call the same `validate_deny_domain_requires_allow_domain` rule and return an error for deny-only input.

### WR-05: The replay cache saturates permanently in long-running sessions; D-29 lets unauthenticated junk consume slots

**File:** `crates/nono-cli/src/request_ids.rs:18-27`; `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:2086-2108`
**Issue:** The cache is never pruned. After 4096 requests in one session, every later capability request is denied with "Request replay cache is full". This milestone is about supervisor capabilities for long-running agents, and each AIPC handle brokering request consumes one id.

Because ids are recorded before the session-token check (D-29), a request with a bad or empty token also consumes a slot. The only peer the pipe DACL admits is the session's own child, so this is self-DoS only and never a grant. The fail-closed behaviour is correct (concern 6: acceptable). The availability ceiling, and the fact that it can be reached without authenticating, are not documented as accepted behaviour.
**Fix:** Record the id only after the token check passes; denying a bad token needs no replay entry. Then either bound the cache with time-based expiry (ids are random 128-bit, so an evicted id cannot be predicted), or document the 4096-request session ceiling as an accepted limit in the dispositions.

### WR-06: Windows consent prompts other than TerminalApproval write to stderr without checking it is the console

**File:** `crates/nono-cli/src/terminal_prompt.rs:488-493`; `crates/nono-cli/src/output.rs:1484-1514`; `crates/nono-cli/src/profile_cmd.rs:415-418`; `crates/nono-cli/src/rollback_ui.rs:28-46`
**Issue:** `WindowsConsole::write_str` writes the notice and the full prompt to `std::io::stderr()`, while the answer is read from `CONIN$`. `TerminalApproval` first requires `stderr.is_terminal()`. The CWD-share, rollback and promote prompts check only stdin (or nothing). With `2>log`, the prompt naming the directory to share, or the restore or promote action, is invisible, yet a `y` the operator types for some other reason is accepted. Unix writes the prompt to `/dev/tty`.
**Fix:** In `WindowsConsole`, open `\\.\CONOUT$` next to `CONIN$` and write the prompt there. If `CONOUT$` cannot be opened, deny (D-02). That makes every prompt visible on the same console it reads from.

## Info

### IN-01: Concern 1 (`matching_deny_path` case/verbatim) classified

**File:** `crates/nono-cli/src/why_runtime.rs:291-299`
**Issue:** Both sides go through `try_canonicalize`, so existing ancestors resolve to on-disk case with the `\\?\` prefix. A miss happens only when the non-existent *tail* differs in case. Because Windows does not enforce deny paths (CR-01), a miss falls through to the allow-list verdict, which matches enforcement, so the miss is not a fail-open. The disposition text ("over-report ALLOWED") should be rewritten once CR-01 is fixed. The `max_by_key(len)` selection is cosmetic.
**Fix:** Fold this into the CR-01 rewrite. Keep the Phase 126 WPATH-03 carry-forward only for platforms that enforce deny paths.

### IN-02: Concern 4 (#2047) confirmed; trade-offs

**File:** `crates/nono-cli/src/exec_strategy/supervisor_linux.rs:1210-1235`, `:1168-1188`
**Issue:** `evaluate_network_sockaddrs` returns `DenyEacces` whether or not `throttle.admit()` succeeds, and allowed calls never touch the budget, so enforcement is never throttled. Trade-offs:
- A flood of AF_UNIX connects now runs `decide_network_notification` (path canonicalization, `/proc` reads) once per syscall, with no pre-policy bound. Supervisor CPU is limited only by how fast the child issues syscalls.
- Suppressed denials skip `record_af_unix_ipc_denial`, so the footer's IPC diagnostics under-report. With the new #1816 evidence gating, that can suppress useful guidance.
**Fix:** Record both points in the #2047 disposition row. Optionally keep a cheap, non-enforcing cap on per-second work, logged only.

### IN-03: Concern 3 classified: fallback is guarded, network term is generic

**File:** `crates/nono-cli/src/diagnostic/formatter.rs:1988-2003`, `:2058-2066`
**Issue:** The `suggested_flag_for_path` fallback goes through the guarded `suggested_flag_parts`, so on its own it cannot widen to a root. CR-02 and WR-03 still apply. The network term emits only `--allow-net` (no host), gated on `stderr_network_diagnostic`, so it cannot produce a host-specific over-broad suggestion. `--allow-net` itself is a full network grant; that is by design, not a widening bug. The open item from plan 10 (unobserved by tests) still stands.
**Fix:** Add one test per fallback branch so the 125-10 perturbation rows C45b-C45d and C-NETa go red.

### IN-04: Concern 5 classified: learn and promote are fail-closed, with minor clarity gaps

**File:** `crates/nono-cli/src/learn_runtime.rs:62-68`; `crates/nono-cli/src/profile_cmd.rs:411-418`
**Issue:**
- `unwrap_or(false)` correctly denies, but it prints "Aborted." and drops the guard error, so a console failure looks like the user said no.
- `promote_confirm` on Windows goes through `read_consent_line`, which opens a `PromptSession` and then arms, flushes and restores the console, so it is fully guarded. However, its doc says an unarmable console "is treated as not confirmed", while the code propagates `Err` with `?` and the command fails. That is still fail-closed.
- Windows promote now reads `CONIN$` instead of stdin, so scripts that piped `y` to it break. That is the intended direction (use `--yes`).
**Fix:** Log the guard error at warn level in learn. Correct the `promote_confirm` doc comment.

### IN-05: `*` is in the shell-safe hostname alphabet

**File:** `crates/nono-cli/src/query_ext.rs:962-967`
**Issue:** `--allow-domain *.com` passes `is_shell_safe_hostname`. That is shell glob syntax and a very broad allow. Today the host reaches this code only from the operator's own `nono why --host`, so the impact is low. Any future caller that passes an agent-observed host, such as the deferred #1992 footer, would inherit it.
**Fix:** Allow `*` only as a leading `*.` label, refuse `*.<public suffix>`, or shell-quote the suggestion.

### IN-06: Case folding in the guard is ASCII-only

**File:** `crates/nono-cli/src/query_ext.rs:813-825`
**Issue:** `to_ascii_lowercase` does not fold non-ASCII characters. NTFS compares case-insensitively with its upcase table, so `C:\Users\Ñame` and `c:\users\ñame` compare unequal. Roots come from the same APIs, so a mismatch is unlikely, but it can be triggered by input the child controls, which feeds CR-02.
**Fix:** After CR-02's canonicalization, compare the canonical (on-disk-case) forms. That removes the need for case folding on existing components.

---

_Reviewed: 2026-10-20T12:00:00Z_
_Reviewer: Claude (gsd-code-reviewer)_
_Depth: standard_
