# D-10 — `nono shell` interactive-render defect: root cause, blast radius, branch decision

**Investigated:** Plan 119-03, 2026-09-08 (this dev host)
**Branch decision: FIX** — executed, live-verified, regression-tested.

## 1. Does the symptom still reproduce at current HEAD?

**Yes**, confirmed live at commit `80776c1c` (HEAD when this plan started), reproduced fresh
(not trusted from the stale evidence doc). From PowerShell, `Remove-Item Env:PWD` first (D-13),
then:

```
$dir = "$env:USERPROFILE\nono-shell-probe"; Set-Location $dir
nono.exe shell --shell cmd.exe --read "$dir" -vvv
```

with stdin piped ("echo HELLO_MARKER_12345`r`nexit`r`n") and a bounded wait. Result: **the
process hung indefinitely** — killed at the 8-10s mark via `taskkill /T /F` in every pre-fix run.
Process-tree inspection during the hang showed:

- `nono.exe` (supervisor) — alive
- `nono-shell-broker.exe --shell cmd.exe --inherit-handle 0x... --inherit-handle 0x... --cwd ...`
  — alive
- a hidden `conhost.exe --headless ...` (nono.exe's own ConPTY host) — alive
- `cmd.exe` (the confined grandchild) — alive, but never produced output and never exited

The broker's own log showed `broker: spawned child child_pid=<n> app_container=false` (the
`WindowsTokenArm::BrokerLaunch` PTY arm) but **never** printed `broker: child exited` — exactly
matching the residual-item wording in `.planning/debug/resolved/broker-receipt-not-written.md`
and D-10/D-12 in `119-CONTEXT.md`. This is the same symptom, confirmed fresh, not stale.

## 2. Root cause — named API/file:line

**The failing mechanism is a missing pump / handle-inheritance defect this fork controls, not an
OS refusal.** Two design generations of `nono shell`'s Windows interactivity coexist in the tree,
and only one of them actually works:

1. **The working mechanism (Phase 31, field-validated 2026-05-08/09):** the confined grandchild
   inherits the broker's (and therefore `nono.exe`'s) **already-attached real console** directly.
   Confirmed by reading `nono-shell-broker/src/main.rs`: the grandchild-spawn function (the
   `run()` body, ~line 1136 onward) **never** sets `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`
   (grep-confirmed zero occurrences of `PSEUDOCONSOLE`/`CreatePseudoConsole`/`hpcon` anywhere in
   that file) and, on the PTY arm specifically (`args.no_pty == false`), never binds any stdio
   handles either (`STARTF_USESTDHANDLES` is gated behind `args.no_pty && inherit_handles.len()
   >= 3`, `main.rs:1422-1430`). Per Windows process-creation semantics and the file's own doc
   comment (`main.rs:1376-1379`, "no new-console flag, no pseudoconsole proc-thread attribute —
   child inherits the broker's already-attached console"), the grandchild simply inherits
   whatever console the broker itself is attached to. This is deliberate: the same file spawns
   this grandchild under a **Low-integrity primary token**
   (`nono::create_low_integrity_primary_token()`, `main.rs:1232`), and attaching a Low-IL child
   directly via `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` is the exact shape that historically crashed
   with `STATUS_DLL_INIT_FAILED` (`0xC0000142`) — root-caused in
   `.planning/debug/resolved/nono-shell-status-dll-init-failed.md` as a CSRSS console-subsystem
   ALPC connect denied at Low-IL during `KernelBase!BaseDllInitialize` →
   `ConClntInitialize`. That same file's Postscript records the fix: "`KernelBase`'s
   `ConClntInitialize` does skip the CSRSS ALPC connect when the Low-IL child **inherits its
   parent's already-attached console**" — i.e. console inheritance, not fresh pseudoconsole
   attachment, is what makes the Low-IL grandchild able to start at all. This mechanism is
   correct and still live.

2. **The orphaned mechanism (Phase 30, predates the Phase 31 pivot):** `nono.exe` still allocates
   a real ConPTY per interactive shell — `pty_proxy_windows::open_pty()` calls
   `CreatePseudoConsole()` and returns a `PtyPair { hpcon, input_write, output_read }`
   (`crates/nono-cli/src/pty_proxy_windows.rs:63-85`) — and, until this fix,
   `WindowsSupervisorRuntime::start_interactive_terminal_io()`
   (`crates/nono-cli/src/exec_strategy_windows/supervisor.rs`, was lines 978-1108) unconditionally
   spawned three background threads whenever `self.pty.is_some()`: (a) a thread reading
   `pty.output_read` and writing to this supervisor's own real stdout, (b) a thread reading this
   supervisor's own real **stdin** and writing to `pty.input_write`, (c) a poller calling
   `ResizePseudoConsole(hpcon, ...)`. Only the two ConPTY **pipe handle values**
   (`input_write`/`output_read`) are ever transmitted to the broker (as `--inherit-handle 0x...`
   args, `exec_strategy_windows/launch.rs:2495,2597-2600`) — `hpcon` itself is never passed to the
   broker at all, in any form. Because the grandchild is never attached to this pseudoconsole
   (mechanism 1 above), `h_output_write` (the ConPTY's child-side handle, closed by `open_pty()`
   right after `CreatePseudoConsole()` returns per standard ConPTY hygiene) is never written to by
   anyone — thread (a) blocks forever on an empty pipe, harmlessly. Thread (b), however, is
   actively harmful: it reads the supervisor's own real stdin **in a tight loop** and forwards
   every byte into the orphaned `input_write` pipe (a dead end — nothing is attached to `hpcon`).
   Since the real console's input queue is shared across every process attached to it
   (`nono.exe` → broker → grandchild, by inheritance), and thread (b) races the grandchild's own
   console read with no other work to do, **it wins essentially every race and consumes the
   keystrokes the grandchild needed** before the grandchild's own `ReadConsole` call ever sees
   them.

**Named root cause:** `WindowsSupervisorRuntime::start_interactive_terminal_io()`'s stdin-forwarding
thread (formerly at `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:1038-1059`) reads this
supervisor process's own real console stdin and forwards it into a ConPTY pipe
(`PtyPair::input_write`) that the confined grandchild is never attached to — starving the
grandchild, which inherits and needs to read the SAME real console directly, of all keyboard
input. This is vestigial Phase-30 machinery that was never decommissioned when Phase 31's
broker-console-inheritance design (which does not use ConPTY attachment at all) superseded it.

## 3. Workload-generality and host-generality (D-12, two separate findings)

**(a) Workload-generality — CONFIRMED, live, on this host.** The defect was reproduced with
`nono shell --shell cmd.exe` — a minimal, non-engine-specific System32 binary requiring no
engine-specific profile. It is not specific to any TUI client (e.g. `claude`); the mechanism
(a competing reader of the shared real console) is agnostic to which program the broker spawns.
Evidence: the hang reproduced identically across every pre-fix run of `nono shell --shell cmd.exe`
(3 separate invocations during this investigation), and the fix's regression test
(`windows_shell_broker_launch_delivers_keystrokes_to_confined_child`) uses the same minimal
`cmd.exe` target.

**(b) Host-generality — UNCONFIRMED — no second Windows machine available this session.** Per
`119-RESEARCH.md`'s Environment Availability table and the same caveat already recorded in
`119-D08-PPL-PROBE-RESULT.md` for the adjacent finding, this investigation had access to only one
Windows host. The root cause identified in §2 is a pure code-path defect (a background thread
racing for console input) with no dependency on host-specific state (no registry key, no AV
product, no specific Windows build number was implicated by the diagnostic chain) — so there is
no positive evidence suggesting host-specificity, but that absence-of-evidence is an **inference**,
not a confirmed cross-host finding. Stated explicitly per D-12's mandate: **every Windows user on
the `BrokerLaunch` (interactive, non-`windows_low_il_broker`) PTY arm would be expected to hit this
same defect**, because the mechanism is a deterministic code path (not a race that only sometimes
loses, not a resource limit, not a driver/AV interaction) — but this expectation is reasoned from
the code, not measured on a second host. This is the correct framing per D-12's own worked example
(the macOS `setpgid`/`setsid` defect that a "this host" framing hid for months): the mechanism here
is not host-state-dependent by construction, so it is treated as **universal-by-code-analysis,
host-generality unconfirmed-by-measurement**.

## 4. Relationship to the adjacent 119-02 GLE=203 finding

**Independent — different failure, different arm, different mechanism.** 119-02's finding
(`119-D08-PPL-PROBE-RESULT.md`) is that `nono-shell-broker.exe`'s `CreateProcessW` fails
**before the grandchild ever exists** on the `WindowsTokenArm::BrokerLaunchNoPty` (AppContainer,
`app_container=true`) arm, with `GetLastError=203` (`ERROR_ENVVAR_NOT_FOUND`), traced (not yet
isolated) to the broker inheriting the confined child's sanitized (redirected `LOCALAPPDATA`)
environment. This plan's defect is on the **different** `WindowsTokenArm::BrokerLaunch`
(non-AppContainer, `app_container=false`) PTY arm, where the grandchild **does** spawn
successfully (`broker: spawned child` observed in every repro) — the failure is entirely
downstream of spawn, in interactive I/O delivery, and has nothing to do with environment
variables, `LOCALAPPDATA`, or `CreateProcessW` failing. The two arms share the broker binary and
some plumbing (`--inherit-handle` argv shape, `dedup_handles_preserve_order`) but diverge sharply
in mechanism at the point each defect lives: 119-02's is an environment-inheritance defect at
child-creation time; this plan's is a console-input-ownership race after the child already exists
and is running. **No shared root cause; report separately, as instructed.**

## 5. Branch decision: FIX

Per D-10's rule ("in-process failure we control (handle inheritance, pseudoconsole sizing, a
missing pump) → fix it"), this defect is precisely that shape — a missing/incorrect wiring
decision this fork made and controls, not a Windows API refusing a legitimate request. **FIX
executed** (see below), with a regression test and full verification. This is distinct from (and
does not reopen) the Phase 30 finding that direct `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` attachment
at Low-IL is an OS-level refusal (`STATUS_DLL_INIT_FAILED`) — that finding stands, is not disturbed
by this fix, and is in fact the reason mechanism 1 (console inheritance, not ConPTY attachment) is
the correct one to keep as the sole interactivity path for this arm.

## 6. Fix executed

**File:** `crates/nono-cli/src/exec_strategy_windows/supervisor.rs`,
`WindowsSupervisorRuntime::start_interactive_terminal_io()`.

**Change:** removed the two harmful/dead relay threads (stdin→`input_write` forwarder;
`output_read`→stdout forwarder) and the dead `ResizePseudoConsole` poller. Kept the
`SetConsoleCtrlHandler` registration (correct and orthogonal — it lets the grandchild, not this
supervisor, absorb Ctrl-C on the shared console). `self.pty` (the `PtyPair`) is still allocated
and kept alive for the session's lifetime (its `Drop` still closes the pseudoconsole and pipe
handles cleanly on exit); nothing further reads or writes it. No change to `should_allocate_pty`,
token-arm selection (`select_windows_token_arm`), or any AppContainer/Low-IL/handle-passing
plumbing in `launch.rs` or `nono-shell-broker/src/main.rs` — this fix is scoped entirely to
removing the one supervisor-side background activity that competed with the grandchild for the
shared console, with zero change to isolation posture, token shape, or which handles are passed to
the broker.

**Files actually touched by this task** (differs from the plan's `files_modified` frontmatter,
which listed `crates/nono-shell-broker/src/main.rs`,
`crates/nono-cli/src/exec_strategy_windows/launch.rs`, `crates/nono-cli/src/pty_proxy_windows.rs`,
and `crates/nono-cli/src/supervised_runtime.rs` as candidates — none of those needed a change; the
plan's own `<interfaces>` block, unlike its frontmatter, correctly anticipated
`exec_strategy_windows/supervisor.rs` as a candidate location for "the actual read/write relay
loop", and that is exactly where the defect and the fix live):

- `crates/nono-cli/src/exec_strategy_windows/supervisor.rs` (the fix)
- `crates/nono-cli/tests/windows_shell_interactive.rs` (new regression test)
- `crates/nono-cli/tests/common/mod.rs` (one-line doc-comment accuracy update — a second caller of
  `take_ownership_for_current_user` now exists)
- this diagnosis artifact

## 7. Live verification

**Before the fix** (HEAD `80776c1c`, unmodified `supervisor.rs`): `nono shell --shell cmd.exe
--read <owned-dir>` with piped stdin/stdout, writing `echo HELLO_MARKER_12345` + `exit`, **hung**
for the full 15s timeout in the integration test and had to be force-killed; the broker's stderr
never printed `broker: child exited`; stdout captured zero bytes.

**After the fix:** the same invocation completed in ~100ms-9s wall time across multiple runs,
exit code 0, stdout containing:

```
C:\Users\OMack\nono-shell-probe>echo HELLO_MARKER_12345
HELLO_MARKER_12345

C:\Users\OMack\nono-shell-probe>exit
```

and stderr containing both `broker: spawned child ... app_container=false` **and** (newly present)
`broker: child exited child_exit_code=0` — the exact line the carried-defect evidence doc said
never appeared.

**Regression test:** `crates/nono-cli/tests/windows_shell_interactive.rs::
windows_shell_broker_launch_delivers_keystrokes_to_confined_child` (marked `#[ignore]`, matching
this suite's existing convention for tests that depend on live interactive-console-inheritance
behavior — see `env_vars.rs`'s `windows_run_allows_*_live_run` tests for the same pattern).
**Perturbation-proved**: reverted to the pre-fix `supervisor.rs` (`git show HEAD:...`), rebuilt,
re-ran — test **FAILED** with the exact expected message ("nono shell did not exit within 15s --
the confined child was starved of input"). Restored the fix, rebuilt, re-ran — test **PASSED**.
Ran twice more after restoring to confirm stability (8.90s and 11.57s elapsed, both `ok`).

```
cargo test -p nono-sandbox-cli --test windows_shell_interactive -- --ignored
running 1 test
test windows_shell_broker_launch_delivers_keystrokes_to_confined_child ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

## 8. Full verification gates

- `cargo build --workspace` — clean (only a pre-existing benign linker warning, `LNK4078`, unrelated
  to this change and present before it).
- `cargo clippy --workspace --all-targets --all-features -- -D warnings -D clippy::unwrap_used` —
  clean, exit 0.
- `cargo fmt --all -- --check` — clean, zero diff.
- `cargo test -p nono-sandbox-cli --bin nono` — 1738 passed / 9 failed. All 9 failures verified
  **pre-existing and unrelated**: `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`
  writes to the real (non-tempdir) `%APPDATA%\nono\profiles\my-agent.json` and races other parallel
  tests for that path; when it loses, its panic poisons a shared `env lock` `Mutex`, cascading
  `PoisonError` failures into 6 unrelated `config::tests::*` tests and 1 `audit_session` test.
  Confirmed by isolated re-run: the `profile_cmd` test alone passes; all 13 `config::tests::*` pass
  in isolation after removing the stray `my-agent.json`. The 9th failure
  (`exec_strategy::labels_guard::tests::non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap`)
  is the already-documented D-31 non-elevated-host limitation (`117-30-SUMMARY.md`). Logged to
  `deferred-items.md` per the scope-boundary rule; not fixed here (out of scope, unrelated files).
- **Cross-target clippy gate: not applicable.** Grepped every file this task actually edited
  (`supervisor.rs`, the new test file, `tests/common/mod.rs`) for
  `#[cfg(target_os = "linux")]` / `#[cfg(target_os = "macos")]` /
  `#[cfg(any(target_os = "linux", target_os = "macos"))]` — zero matches in all three. The
  CLAUDE.md file-scoped cross-target-clippy MUST does not fire for this change.

## 9. Named Limit — not applicable

The branch decision is FIX, not RECORD, so no BOUND-01 named-limit text is produced by this plan.
Plan 119-06 does not need to cite anything from this file for the boundary page; this file exists
purely as the D-10 diagnosis-and-fix record the plan's own `must_haves.artifacts` requires.
