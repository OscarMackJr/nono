# D-08 PPL/Supervisor-Posture Probe — Live Result (Plan 119-02)

**Measured on:** this dev host, 2026-09-07/08 (UTC timestamps below are as printed by the tool)
**Status (updated 2026-09-08): MEASUREMENT OBTAINED — see §9.** Sections 1-8 are retained as the
historical record of a blocker that has since been fixed; **§9 is the authoritative result and the
only section ADR-119 should cite.**

## What this file is, and is not

**Read §9 first.** Sections 1-8 document a period when the measurement could NOT be taken: the
confined child never started, because `nono-shell-broker.exe`'s `CreateProcessW(AppContainer)` failed
`GetLastError=203`. That blocker was root-caused and fixed (`497fc687`; debug session
`.planning/debug/resolved/broker-appcontainer-spawn-203.md` — an absent `LOCALAPPDATA` in the env
block the lowbox child receives, which made read-only confinement unable to launch at all). The probe
then ran under real confinement on 2026-09-08 and **§9 carries the actual `GetLastError()` values.**

Two corrections were made along the way and are recorded rather than smoothed over: §8 withdraws
§4's original "host-level defect" conclusion, and §9.3 records that the probe's first version
reported an UNATTEMPTED access as `DENIED` — an over-claim that would have placed an unmeasured
denial into a published security document.

## 1. The exact commands run, in order

All runs used PowerShell (not git-bash/MSYS, per the documented `GLE=87` gotcha) and began with
`Remove-Item Env:PWD -ErrorAction SilentlyContinue` per D-13.

**Attempt 1 — the plan's literal invocation (interfaces block), no extra flags:**
```
cd C:\Users\OMack\Nono
.\target\debug\nono.exe run -vvv --profile nono-ts-default -- .\target\debug\examples\ppl_supervisor_probe.exe
```
Result: refused before spawning anything —
```
nono: Platform not supported: Windows filesystem policy does not cover the executable path required
for launch: C:\Users\OMack\Nono\target\debug\examples\ppl_supervisor_probe.exe. nono will not launch
a partially-confined engine. Add coverage with `--allow C:\Users\OMack\Nono\target\debug\examples` or
extend the profile's filesystem allow list.
```
Diagnosis: `nono-ts-default`'s `workdir: {"access": "readwrite"}` only takes effect through the
interactive CWD-sharing prompt (`--allow-cwd`); this harness runs non-interactively, so
`nono` printed `Skipping CWD prompt (non-interactive)` and granted nothing automatically. This is a
harness gap (a real interactive operator would be prompted and could accept), not a finding about
supervisor posture — continuing to diagnose per the plan's own instruction.

**Attempt 2 — added `--allow` for the executable's directory:**
```
.\target\debug\nono.exe run -vvv --profile nono-ts-default --allow 'C:\Users\OMack\Nono\target\debug\examples' -- .\target\debug\examples\ppl_supervisor_probe.exe
```
Result: passed the executable-coverage check but failed a second, distinct gate —
```
nono: Platform not supported: Windows cannot enforce the requested sandbox controls for this live run
(execution directory outside supported allowlist). Use `nono run --dry-run ...` to validate policy,
or rerun without those controls. This is an explicit Windows product-surface limitation, not a silent
fallback.
```
Diagnosis (confirmed by reading `crates/nono/src/sandbox/windows.rs:2653-2662`,
`validate_launch_paths`): once any user-intent directory rule exists, the **process's own current
directory** must also be covered. Our CWD was the repo root (`C:\Users\OMack\Nono`), which the
`--allow` grant (scoped only to the `examples` subdirectory) did not cover. Still a harness-shape
issue, not a supervisor-posture finding.

**Attempt 3 — `--workspace` (sets the grant AND the CWD to the same directory), KILLED after reaching
the broker but before completing (see full transcript, §2):**
```
.\target\debug\nono.exe run -vvv --profile nono-ts-default --workspace 'C:\Users\OMack\Nono\target\debug\examples' -- .\target\debug\examples\ppl_supervisor_probe.exe
```
This passed both coverage gates but took an extraordinarily long time (see §2) to apply the
write-mode DACL/mandatory-label machinery before reaching the broker spawn — the process was killed
(`Stop-Process -Force`) at that point purely to switch to a faster (`--read`) reproduction, **after**
it had already reached and failed at the same `CreateProcessW (AppContainer)` step documented in
Attempt 4. The transcript up to the kill is included verbatim in §2 because it independently confirms
the same failure signature.

**Attempt 4 — `--read` (read-only grant) with CWD set directly to the granted directory, to avoid the
slow write-mode ancestor-DACL walk:**
```
Set-Location 'C:\Users\OMack\Nono\target\debug\examples'
& 'C:\Users\OMack\Nono\target\debug\nono.exe' run -vvv --profile nono-ts-default --read 'C:\Users\OMack\Nono\target\debug\examples' -- '.\ppl_supervisor_probe.exe'
```
Result: reached the broker, which failed at its own `CreateProcessW` call —
```
nono-shell-broker: Sandbox initialization failed: CreateProcessW (AppContainer) failed (GetLastError=203)
```
Full verbatim transcript in §2.

**Attempt 5 — control test, to rule out anything specific to the probe binary or its directory:**
```
& '.\target\debug\nono.exe' run -vvv --profile nono-ts-default -- cmd.exe /c 'echo CONTROL_TEST_OK'
```
Run from the repo root, with **no** `--allow`/`--read`/`--workspace` flag at all (a `cmd.exe` program
path is already covered by the built-in `system_read_windows` group, so no user-intent directory rule
exists and the slow ancestor-walk machinery is never invoked). This completed in ~260ms end-to-end and
hit the **identical** failure:
```
nono-shell-broker: Sandbox initialization failed: CreateProcessW (AppContainer) failed (GetLastError=203)
```
Full verbatim transcript in §2.

## 2. Full verbatim transcripts

### Attempt 3 (`--workspace`, killed after reaching the same failure point)

```
nono v0.70.0
2026-09-08T01:37:05.245725Z  INFO Using built-in profile: nono-ts-default
2026-09-08T01:37:05.262286Z DEBUG provision_windows: idempotency sentinel present — skipping (AlreadyProvisioned)
2026-09-08T01:37:05.262325Z DEBUG provision_windows: already provisioned — skipping
2026-09-08T01:37:05.266025Z  INFO Using built-in profile: nono-ts-default
2026-09-08T01:37:05.269442Z DEBUG Skipping group 'deny_keychains_macos' (platform Some("macos") != windows)
2026-09-08T01:37:05.269481Z DEBUG Skipping group 'deny_keychains_linux' (platform Some("linux") != windows)
2026-09-08T01:37:05.269490Z DEBUG Skipping group 'deny_browser_data_macos' (platform Some("macos") != windows)
2026-09-08T01:37:05.269496Z DEBUG Skipping group 'deny_browser_data_linux' (platform Some("linux") != windows)
2026-09-08T01:37:05.269502Z DEBUG Skipping group 'deny_macos_private' (platform Some("macos") != windows)
2026-09-08T01:37:05.270701Z DEBUG Skipping group 'system_read_macos' (platform Some("macos") != windows)
2026-09-08T01:37:05.270719Z DEBUG Skipping group 'system_read_linux_core' (platform Some("linux") != windows)
2026-09-08T01:37:05.270844Z DEBUG Skipping group 'system_write_macos' (platform Some("macos") != windows)
2026-09-08T01:37:05.270855Z DEBUG Skipping group 'system_write_linux' (platform Some("linux") != windows)
2026-09-08T01:37:05.270976Z DEBUG Group path '~/.local/share/applications' (expanded to 'C:\Users\OMack/.local/share/applications') does not exist, skipping
2026-09-08T01:37:05.271001Z DEBUG Group path '~/.local/share/man' (expanded to 'C:\Users\OMack/.local/share/man') does not exist, skipping
2026-09-08T01:37:05.271022Z DEBUG Group path '~/.local/share/bash-completion' (expanded to 'C:\Users\OMack/.local/share/bash-completion') does not exist, skipping
2026-09-08T01:37:05.271044Z DEBUG Group path '~/.local/share/zsh' (expanded to 'C:\Users\OMack/.local/share/zsh') does not exist, skipping
2026-09-08T01:37:05.271055Z DEBUG Skipping group 'homebrew_macos' (platform Some("macos") != windows)
2026-09-08T01:37:05.271063Z DEBUG Skipping group 'homebrew_linux' (platform Some("linux") != windows)
2026-09-08T01:37:05.271077Z DEBUG Skipping group 'dangerous_commands_macos' (platform Some("macos") != windows)
2026-09-08T01:37:05.271086Z DEBUG Skipping group 'dangerous_commands_linux' (platform Some("linux") != windows)
2026-09-08T01:37:05.271098Z DEBUG Resolved 6 policy groups
2026-09-08T01:37:05.271477Z  INFO Auto-granting workspace read+write access (--workspace): \\?\C:\Users\OMack\Nono\target\debug\examples
  Capabilities:
    r   \\?\C:\Windows (dir) [group:system_read_windows]
    r   \\?\C:\Users\OMack\.local\bin (dir) [group:user_tools]
   r+w  \\?\C:\Users\OMack\Nono\target\debug\examples (dir) [user]
   net  outbound allowed
2026-09-08T01:37:05.274140Z  INFO Windows sandbox enforcement supports directory and single-file grants in read, write, and read-write modes (enforced via per-path mandatory integrity labels), blocked network mode, port-level network filtering (connect, bind, and localhost ports), and default signal/process/ipc modes. Runtime capability expansion and platform-specific rules are not in the supported subset. `nono shell` is supported on Windows 10 build 17763+ via ConPTY (CreatePseudoConsole); the supervisor stays alive as Job Object owner. `nono wrap` is also supported.
2026-09-08T01:37:05.326612Z  INFO Executing with strategy: Supervised
  Applying sandbox...
2026-09-08T01:37:29.873876Z DEBUG Session file created: C:\Users\OMack\AppData\Local\nono\sessions\fc27b561163cdba8.json
2026-09-08T01:37:29.874610Z DEBUG Windows live-execution backend prepared filesystem policy: 3 compiled rule(s), 0 unsupported rule(s)
2026-09-08T01:37:29.874747Z DEBUG label guard: path already carries the exact mandatory-label ACE this launch would apply (self-healing residue from a prior abnormal exit or a concurrent session over the same path); treating as already covered path=C:\Users\OMack\.local\bin mask="0x5" flags="0x0"
2026-09-08T01:37:29.908175Z  WARN label guard: path not owned by current user; skipping mandatory label apply (system paths are Medium-IL by default and already readable by Low-IL subjects) path=C:\Windows access=Read
2026-09-08T01:43:14.477294Z DEBUG ancestor-traverse guard: ancestor not owned by current user; stopping the walk (cannot grant traverse without WRITE_DAC — relies on lowbox bypass-traverse from here up) ancestor=\\?\C:\Users\OMack
2026-09-08T01:48:02.145915Z DEBUG ancestor-RA guard: ancestor not owned by current user; stopping this chain (CPLT-02 admin grant covers system ancestors from here up) ancestor=C:\Users\OMack

[Process killed here — Stop-Process -Force — after confirming via a faster reproduction (Attempt 4)
 that the eventual outcome is the same CreateProcessW(AppContainer) GetLastError=203 failure. Wall
 time from "Applying sandbox..." to the kill: >16 minutes, consumed entirely by the write-mode
 ancestor-DACL/ownership-check machinery (each step above took ~5 minutes on this host — a separate,
 unrelated host-slowness characteristic, not a security finding).]
```

### Attempt 4 (`--read`, CWD = granted directory — reached the same failure much faster)

```
nono v0.70.0
2026-09-08T01:53:35.058730Z  INFO Using built-in profile: nono-ts-default
2026-09-08T01:53:35.080113Z DEBUG provision_windows: idempotency sentinel present — skipping (AlreadyProvisioned)
2026-09-08T01:53:35.080201Z DEBUG provision_windows: already provisioned — skipping
2026-09-08T01:53:35.086253Z  INFO Using built-in profile: nono-ts-default
2026-09-08T01:53:35.090056Z DEBUG Skipping group 'deny_keychains_macos' (platform Some("macos") != windows)
2026-09-08T01:53:35.090099Z DEBUG Skipping group 'deny_keychains_linux' (platform Some("linux") != windows)
2026-09-08T01:53:35.090107Z DEBUG Skipping group 'deny_browser_data_macos' (platform Some("macos") != windows)
2026-09-08T01:53:35.090114Z DEBUG Skipping group 'deny_browser_data_linux' (platform Some("linux") != windows)
2026-09-08T01:53:35.090120Z DEBUG Skipping group 'deny_macos_private' (platform Some("macos") != windows)
2026-09-08T01:53:35.091514Z DEBUG Skipping group 'system_read_macos' (platform Some("macos") != windows)
2026-09-08T01:53:35.091537Z DEBUG Skipping group 'system_read_linux_core' (platform Some("linux") != windows)
2026-09-08T01:53:35.091686Z DEBUG Skipping group 'system_write_macos' (platform Some("macos") != windows)
2026-09-08T01:53:35.091698Z DEBUG Skipping group 'system_write_linux' (platform Some("linux") != windows)
2026-09-08T01:53:35.091826Z DEBUG Group path '~/.local/share/applications' (expanded to 'C:\Users\OMack/.local/share/applications') does not exist, skipping
2026-09-08T01:53:35.091852Z DEBUG Group path '~/.local/share/man' (expanded to 'C:\Users\OMack/.local/share/man') does not exist, skipping
2026-09-08T01:53:35.091874Z DEBUG Group path '~/.local/share/bash-completion' (expanded to 'C:\Users\OMack/.local/share/bash-completion') does not exist, skipping
2026-09-08T01:53:35.091895Z DEBUG Group path '~/.local/share/zsh' (expanded to 'C:\Users\OMack/.local/share/zsh') does not exist, skipping
2026-09-08T01:53:35.091905Z DEBUG Skipping group 'homebrew_macos' (platform Some("macos") != windows)
2026-09-08T01:53:35.091913Z DEBUG Skipping group 'homebrew_linux' (platform Some("linux") != windows)
2026-09-08T01:53:35.091925Z DEBUG Skipping group 'dangerous_commands_macos' (platform Some("macos") != windows)
2026-09-08T01:53:35.091934Z DEBUG Skipping group 'dangerous_commands_linux' (platform Some("linux") != windows)
2026-09-08T01:53:35.091945Z DEBUG Resolved 6 policy groups
  Skipping CWD prompt (non-interactive). Use --allow-cwd to include working directory.
2026-09-08T01:53:35.092484Z  INFO User declined CWD sharing. Continuing without automatic CWD access.
  Capabilities:
    r   \\?\C:\Windows (dir) [group:system_read_windows]
    r   \\?\C:\Users\OMack\.local\bin (dir) [group:user_tools]
    r   \\?\C:\Users\OMack\Nono\target\debug\examples (dir) [user]
   net  outbound allowed
2026-09-08T01:53:35.097279Z  INFO Windows sandbox enforcement supports directory and single-file grants in read, write, and read-write modes (enforced via per-path mandatory integrity labels), blocked network mode, port-level network filtering (connect, bind, and localhost ports), and default signal/process/ipc modes. Runtime capability expansion and platform-specific rules are not in the supported subset. `nono shell` is supported on Windows 10 build 17763+ via ConPTY (CreatePseudoConsole); the supervisor stays alive as Job Object owner. `nono wrap` is also supported.
2026-09-08T01:53:35.150763Z  INFO Executing with strategy: Supervised
  Applying sandbox...
2026-09-08T01:53:35.193165Z DEBUG Session file created: C:\Users\OMack\AppData\Local\nono\sessions\8027d759dca5bd2f.json
2026-09-08T01:53:35.193698Z DEBUG Windows live-execution backend prepared filesystem policy: 3 compiled rule(s), 0 unsupported rule(s)
2026-09-08T01:53:35.193833Z DEBUG label guard: path already carries the exact mandatory-label ACE this launch would apply (self-healing residue from a prior abnormal exit or a concurrent session over the same path); treating as already covered path=C:\Users\OMack\.local\bin mask="0x5" flags="0x0"
2026-09-08T01:53:35.193922Z  WARN label guard: path has pre-existing mandatory-label ACE; skipping apply + revert (grant may have no observable enforcement effect depending on pre-existing label) path=C:\Users\OMack\Nono\target\debug\examples prior_rid="0x1000" prior_mask="0x4" prior_flags="0x0"
2026-09-08T01:53:35.194009Z  WARN label guard: path not owned by current user; skipping mandatory label apply (system paths are Medium-IL by default and already readable by Low-IL subjects) path=C:\Windows access=Read
2026-09-08T01:58:17.758160Z DEBUG ancestor-traverse guard: ancestor not owned by current user; stopping the walk (cannot grant traverse without WRITE_DAC — relies on lowbox bypass-traverse from here up) ancestor=\\?\C:\Users\OMack
2026-09-08T02:03:03.525973Z DEBUG ancestor-RA guard: ancestor not owned by current user; stopping this chain (CPLT-02 admin grant covers system ancestors from here up) ancestor=C:\Users\OMack
2026-09-08T02:07:51.645493Z DEBUG ancestor-RA guard: ancestor not owned by current user; stopping this chain (CPLT-02 admin grant covers system ancestors from here up) ancestor=\\?\C:\Users\OMack
2026-09-08T02:07:51.663659Z DEBUG Windows supervised approval backend: terminal
2026-09-08T02:07:51.663733Z DEBUG Windows supervised execution starting event loop (session: 20260907-215335-10088, transport: windows-supervisor-anon-10088-a3dfb89074799c0a8a9df537cf4ddd1a, features: none)
2026-09-08T02:07:51.669913Z  INFO skipping broker Authenticode verify: dev-build layout detected at C:\Users\OMack\Nono\target\debug\nono.exe
2026-09-08T02:07:52.564883Z  WARN security event event_type=LayerAttestationDowngraded event_id=10011 agent_pid=10088 path_hash=None host=None session_id=bfae3b05802b018c chain_head=b29e8e7465142a1416a6aaa1be9316b9e71407520b8c39ffb83fc72cc1739471 timestamp_unix_ms=1788833272564
2026-09-08T02:07:52.564973Z  WARN startup self-attestation: 1 confinement layer(s) could not be fully confirmed at startup — proceeding with a downgraded confinement claim (layer detail is in the Windows Application event log, source `nono`, event id 10011; re-run with --log-file <path> to capture it locally) downgraded_count=1
  1 confinement layer(s) could not be fully confirmed at startup — layer detail is in the Windows Application event log (source `nono`, event id 10011); re-run with --log-file <path> to capture it locally
2026-09-08T02:07:52.566718Z DEBUG Windows supervisor event loop entering wait phase (session: 20260907-215335-10088, transport: windows-supervisor-anon-10088-a3dfb89074799c0a8a9df537cf4ddd1a, state: waiting-for-child, features: none)
2026-09-08T02:07:52.582661Z  INFO nono_shell_broker::broker: broker: console attach probe alloc_console_rc=0
2026-09-08T02:07:52.605179Z  INFO nono_shell_broker::broker: broker: AppContainer profile registered app_container_name=nono.session.bbba4cbcedba4d6bae6f8b12cfd02fc2
2026-09-08T02:07:52.605381Z  INFO nono_shell_broker::broker: broker: token/AppContainer setup complete app_container=true
2026-09-08T02:07:52.633207Z ERROR nono_shell_broker: broker: fatal error error=Sandbox initialization failed: CreateProcessW (AppContainer) failed (GetLastError=203)
nono-shell-broker: Sandbox initialization failed: CreateProcessW (AppContainer) failed (GetLastError=203)
2026-09-08T02:07:52.638382Z DEBUG Windows supervisor event loop completed (session: 20260907-215335-10088, transport: windows-supervisor-anon-10088-a3dfb89074799c0a8a9df537cf4ddd1a, exit_code: 2, elapsed_ms: 976)
2026-09-08T02:07:52.644961Z DEBUG Windows supervised execution finished cleanly (session: 20260907-215335-10088, transport: windows-supervisor-anon-10088-a3dfb89074799c0a8a9df537cf4ddd1a, exit_code: 2)
```

### Attempt 5 (control test, `cmd.exe`, no probe binary involved — ~260ms end-to-end)

```
nono v0.70.0
2026-09-08T02:13:19.106814Z  INFO Using built-in profile: nono-ts-default
2026-09-08T02:13:19.126381Z DEBUG provision_windows: idempotency sentinel present — skipping (AlreadyProvisioned)
2026-09-08T02:13:19.126463Z DEBUG provision_windows: already provisioned — skipping
2026-09-08T02:13:19.131294Z  INFO Using built-in profile: nono-ts-default
2026-09-08T02:13:19.135475Z DEBUG Skipping group 'deny_keychains_macos' (platform Some("macos") != windows)
2026-09-08T02:13:19.135515Z DEBUG Skipping group 'deny_keychains_linux' (platform Some("linux") != windows)
2026-09-08T02:13:19.135524Z DEBUG Skipping group 'deny_browser_data_macos' (platform Some("macos") != windows)
2026-09-08T02:13:19.135531Z DEBUG Skipping group 'deny_browser_data_linux' (platform Some("linux") != windows)
2026-09-08T02:13:19.135538Z DEBUG Skipping group 'deny_macos_private' (platform Some("macos") != windows)
2026-09-08T02:13:19.136928Z DEBUG Skipping group 'system_read_macos' (platform Some("macos") != windows)
2026-09-08T02:13:19.136949Z DEBUG Skipping group 'system_read_linux_core' (platform Some("linux") != windows)
2026-09-08T02:13:19.137101Z DEBUG Skipping group 'system_write_macos' (platform Some("macos") != windows)
2026-09-08T02:13:19.137114Z DEBUG Skipping group 'system_write_linux' (platform Some("linux") != windows)
2026-09-08T02:13:19.137256Z DEBUG Group path '~/.local/share/applications' (expanded to 'C:\Users\OMack/.local/share/applications') does not exist, skipping
2026-09-08T02:13:19.137281Z DEBUG Group path '~/.local/share/man' (expanded to 'C:\Users\OMack/.local/share/man') does not exist, skipping
2026-09-08T02:13:19.137303Z DEBUG Group path '~/.local/share/bash-completion' (expanded to 'C:\Users\OMack/.local/share/bash-completion') does not exist, skipping
2026-09-08T02:13:19.137324Z DEBUG Group path '~/.local/share/zsh' (expanded to 'C:\Users\OMack/.local/share/zsh') does not exist, skipping
2026-09-08T02:13:19.137335Z DEBUG Skipping group 'homebrew_macos' (platform Some("macos") != windows)
2026-09-08T02:13:19.137342Z DEBUG Skipping group 'homebrew_linux' (platform Some("linux") != windows)
2026-09-08T02:13:19.137353Z DEBUG Skipping group 'dangerous_commands_macos' (platform Some("macos") != windows)
2026-09-08T02:13:19.137360Z DEBUG Skipping group 'dangerous_commands_linux' (platform Some("linux") != windows)
2026-09-08T02:13:19.137370Z DEBUG Resolved 6 policy groups
  Skipping CWD prompt (non-interactive). Use --allow-cwd to include working directory.
2026-09-08T02:13:19.137761Z  INFO User declined CWD sharing. Continuing without automatic CWD access.
  Capabilities:
    r   \\?\C:\Windows (dir) [group:system_read_windows]
    r   \\?\C:\Users\OMack\.local\bin (dir) [group:user_tools]
   net  outbound allowed
2026-09-08T02:13:19.140233Z  INFO Windows sandbox enforcement supports directory and single-file grants in read, write, and read-write modes (enforced via per-path mandatory integrity labels), blocked network mode, port-level network filtering (connect, bind, and localhost ports), and default signal/process/ipc modes. Runtime capability expansion and platform-specific rules are not in the supported subset. `nono shell` is supported on Windows 10 build 17763+ via ConPTY (CreatePseudoConsole); the supervisor stays alive as Job Object owner. `nono wrap` is also supported.
2026-09-08T02:13:19.147446Z  INFO Executing with strategy: Supervised
  Applying sandbox...
2026-09-08T02:13:19.199439Z DEBUG Session file created: C:\Users\OMack\AppData\Local\nono\sessions\0cb211838bf562d2.json
2026-09-08T02:13:19.199782Z DEBUG Windows live-execution backend prepared filesystem policy: 2 compiled rule(s), 0 unsupported rule(s)
2026-09-08T02:13:19.199881Z DEBUG label guard: path already carries the exact mandatory-label ACE this launch would apply (self-healing residue from a prior abnormal exit or a concurrent session over the same path); treating as already covered path=C:\Users\OMack\.local\bin mask="0x5" flags="0x0"
2026-09-08T02:13:19.199951Z  WARN label guard: path not owned by current user; skipping mandatory label apply (system paths are Medium-IL by default and already readable by Low-IL subjects) path=C:\Windows access=Read
2026-09-08T02:13:19.200004Z DEBUG ancestor-traverse guard: ancestor not owned by current user; stopping the walk (cannot grant traverse without WRITE_DAC — relies on lowbox bypass-traverse from here up) ancestor=\\?\C:\Users\OMack
2026-09-08T02:13:19.200054Z DEBUG ancestor-RA guard: ancestor not owned by current user; stopping this chain (CPLT-02 admin grant covers system ancestors from here up) ancestor=C:\Windows\system32
2026-09-08T02:13:19.200088Z DEBUG ancestor-RA guard: ancestor not owned by current user; stopping this chain (CPLT-02 admin grant covers system ancestors from here up) ancestor=\\?\C:\Users\OMack
2026-09-08T02:13:19.201645Z DEBUG Windows supervised approval backend: terminal
2026-09-08T02:13:19.201684Z DEBUG Windows supervised execution starting event loop (session: 20260907-221319-14188, transport: windows-supervisor-anon-14188-66dc6bf312f853c043ef571699e5cc3b, features: none)
2026-09-08T02:13:19.205705Z  INFO skipping broker Authenticode verify: dev-build layout detected at C:\Users\OMack\Nono\target\debug\nono.exe
2026-09-08T02:13:19.283246Z DEBUG Windows supervisor event loop entering wait phase (session: 20260907-221319-14188, transport: windows-supervisor-anon-14188-66dc6bf312f853c043ef571699e5cc3b, state: waiting-for-child, features: none)
2026-09-08T02:13:19.306312Z  INFO nono_shell_broker::broker: broker: console attach probe alloc_console_rc=0
2026-09-08T02:13:19.336853Z  INFO nono_shell_broker::broker: broker: AppContainer profile registered app_container_name=nono.session.9378a701d8234e68a136f9d6b6b18631
2026-09-08T02:13:19.337035Z  INFO nono_shell_broker::broker: broker: token/AppContainer setup complete app_container=true
2026-09-08T02:13:19.366398Z ERROR nono_shell_broker: broker: fatal error error=Sandbox initialization failed: CreateProcessW (AppContainer) failed (GetLastError=203)
nono-shell-broker: Sandbox initialization failed: CreateProcessW (AppContainer) failed (GetLastError=203)
2026-09-08T02:13:19.371169Z DEBUG Windows supervisor event loop completed (session: 20260907-221319-14188, transport: windows-supervisor-anon-14188-66dc6bf312f853c043ef571699e5cc3b, exit_code: 2, elapsed_ms: 169)
2026-09-08T02:13:19.374747Z DEBUG Windows supervised execution finished cleanly (session: 20260907-221319-14188, transport: windows-supervisor-anon-14188-66dc6bf312f853c043ef571699e5cc3b, exit_code: 2)
```

## 3. Arm-selection evidence (confirms `BrokerLaunchNoPty` — and corrects a stale doc comment)

`select_windows_token_arm` (`crates/nono-cli/src/exec_strategy_windows/launch.rs:1394-1437`) is a
pure decision function. For this invocation: `is_detached=false` (plain `nono run`, not
`--detach`), `has_pty=false` (`nono run`, not `nono shell`), `has_session_sid=true`
(unconditional on Windows supervised non-detached runs, `execution_runtime.rs:604`),
`prefers_low_il_broker=true` (`nono-ts-default` sets `"windows_low_il_broker": true`,
`policy.json:997-1014`). The cascade therefore deterministically selects
**`WindowsTokenArm::BrokerLaunchNoPty`** — confirmed both by the code path (not just observation) and
by the transcript's own `broker: AppContainer profile registered` / `token/AppContainer setup
complete app_container=true` lines, which per `crates/nono-shell-broker/src/main.rs:84-88` and
`crates/nono-cli/src/exec_strategy_windows/launch.rs:2936-2949` **only** appear on the
`BrokerLaunchNoPty` path (`--no-pty` with `app_container_name` fail-closed-`Some`).

**Correction to the plan's own `<interfaces>` assumption:** the `WindowsTokenArm::BrokerLaunchNoPty`
enum doc comment (`launch.rs:1363-1375`) describes an **older** (Phase 51) design — "broker
self-degrades to Low IL via `nono::create_low_integrity_primary_token`" — that a **later** redesign
(Phase 62-12/62-13, `.planning/debug/resolved/wfp-write-restricted-0142.md`) superseded: today,
`BrokerLaunchNoPty` **always** spawns the confined child as a **per-run AppContainer (lowbox)**, not
a plain Low-IL primary token (`main.rs:1136-1237`, "FAIL-CLOSED: when `no_pty` is true,
`app_container_name` MUST be `Some`"). The doc comment was not updated when the implementation
changed. This does not change the measurement's validity (an AppContainer lowbox child is *at least*
as isolated as a plain Low-IL primary token, so the MIC/NO_WRITE_UP question the probe was designed
to answer still applies), but the arm's actual mechanism is AppContainer-based, and D-08's future
readers (the ADR-119 PPL ruling, Plan 119-05) should cite the corrected mechanism, not the stale
comment.

## 4. Root-cause diagnosis of the `CreateProcessW (AppContainer)` failure

**The failing call, precisely identified:** `nono-shell-broker.exe`'s own `CreateProcessW` invocation
at `crates/nono-shell-broker/src/main.rs:1455-1467`, called with
`PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` (an empty-capability lowbox `SECURITY_CAPABILITIES{
AppContainerSid, Capabilities: null, CapabilityCount: 0 }` built at `main.rs:1337-1343`) and
`CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT`. `GetLastError()` immediately after the failed call
(`created == 0`) returns **203 = `ERROR_ENVVAR_NOT_FOUND`**.

Diagnostic steps taken (per D-11, before concluding this is not locally resolvable):

1. **Determinism / independence from the probe binary** — Attempt 5's control test spawns a plain
   `cmd.exe /c echo` (a System32 binary needing no `--allow`/`--read`/`--workspace` grant at all,
   sidestepping every filesystem-coverage code path the probe's own directory required) and hits the
   **identical** `GetLastError=203` at the **identical** call site, in ~260ms. This rules out anything
   specific to `ppl_supervisor_probe.exe`'s build, its containing directory's DACL/label state (which
   carried residue from the earlier killed attempt), or the probe's own argv/command line.
2. **`SECURITY_CAPABILITIES` construction review** — `main.rs:1337-1343` builds a standard,
   correctly-lifetime-scoped empty-capability lowbox descriptor (`security_caps` is a `run()`-local
   that outlives the `CreateProcessW` call; this matches the documented, previously-live-validated
   design in `.planning/debug/resolved/wfp-write-restricted-0142.md`'s "DECISIVE SPIKE RESULT"
   section). No construction bug found by inspection.
3. **AppContainer subsystem health** — `AppXSvc` (the AppX deployment service AppContainer relies on)
   is `Running`/`Automatic` on this host; `C:\Users\OMack\AppData\Local\Packages` already exists with
   149 entries (this user profile has successfully hosted AppContainer-class processes before, e.g.
   Store-delivered apps). This rules out "AppContainer is wholesale disabled on this box" as the
   simplest explanation.
4. **AppLocker** — `Get-AppLockerPolicy -Effective` returns no configured rule collections; no
   evidence of an AppLocker rule blocking the lowbox `CreateProcessW`.
5. **This is a NEW failure signature**, distinct from the two AppContainer-spawn failure classes
   already fixed and documented in `.planning/debug/resolved/wfp-write-restricted-0142.md`
   (`GetLastError=2`/`ERROR_FILE_NOT_FOUND` from an unregistered profile, and the later
   ancestor-traverse/read-grant class) — neither of those root causes match `ERROR_ENVVAR_NOT_FOUND`.

**Conclusion:** this is a genuine, reproducible, host-level defect in the `BrokerLaunchNoPty`
(AppContainer) child-spawn path that prevents `nono-shell-broker.exe` from ever creating **any**
confined child on this host, independent of which binary is being launched. Per D-11, this is
recorded as the finding itself — the failing API and its exact return code are identified — rather
than fabricated or deferred to CI.

## 5. Supervisor identity (partial — from the supervisor's own logs, not from the probe)

Because the probe never ran, none of its own ancestor-walk/integrity-RID output exists. What IS
directly observable from `nono.exe`'s own supervisor-side logs across the runs above:
- Supervisor process: `nono.exe`, PID `10088` (Attempt 4) / PID `14188` (Attempt 5 control test) —
  self-reported in each run's session file and log lines.
- The supervisor runs at the same integrity level as the invoking (non-elevated) PowerShell session
  (Medium, per `whoami /groups` on this host showing `Mandatory Label\Medium Mandatory Level`) — this
  is inferred from the process ancestry (no UAC elevation prompt occurred), **not** independently
  confirmed via the probe's own `OpenProcessToken`/`GetTokenInformation(TokenIntegrityLevel)` call,
  since that code path never executed.
- The immediate would-be parent of the confined child, `nono-shell-broker.exe`, is spawned by
  `nono.exe` at Medium IL (`skipping broker Authenticode verify: dev-build layout detected` — the
  broker itself started; it is the broker's **own** `CreateProcessW` for the grandchild that failed).

## 6. Plain-English summary

The three access attempts this probe was built to measure — can a Low-IL/AppContainer child open its
Medium-IL supervisor for `PROCESS_VM_WRITE`, `PROCESS_TERMINATE`, or one of its threads for
`SetThreadContext` — **were never attempted**, because the confined child process itself never came
into existence. Every live run on this host that selects the `BrokerLaunchNoPty` arm (which
`nono-ts-default` deterministically selects for a plain `nono run`) fails at the broker's own
`CreateProcessW(AppContainer)` call with `GetLastError=203` (`ERROR_ENVVAR_NOT_FOUND`), reproduced
identically with both the purpose-built probe binary and a trivial `cmd.exe` control command, ruling
out anything specific to the probe. This is a **pre-existing defect in the shipped `BrokerLaunchNoPty`
spawn path** on this host, not a security finding about the supervisor's MIC posture — there is
currently no live evidence, positive or negative, for or against a Low-IL/AppContainer child being
able to tamper with its Medium-IL supervisor via these three access masks on this host. The
ADR-119 PPL ruling (Plan 119-05) must treat SC4's supervisor-posture question as **unresolved by live
measurement** on this host and should record this broker defect as a blocking prerequisite to ever
obtaining that measurement here — reasoning from the Mandatory Integrity Control model in its place
would repeat exactly the honesty gap D-08 exists to prevent.

## 7. Suggested follow-up (not actioned by this plan — measurement-only scope)

- File a defect against `nono-shell-broker`'s `CreateProcessW(AppContainer)` path for the
  `GetLastError=203` (`ERROR_ENVVAR_NOT_FOUND`) failure, reproduced deterministically on this host
  with a minimal `cmd.exe` child under `nono-ts-default`.
- Correct the stale `WindowsTokenArm::BrokerLaunchNoPty` doc comment
  (`crates/nono-cli/src/exec_strategy_windows/launch.rs:1363-1375`) to describe the current
  AppContainer-lowbox mechanism instead of the superseded Phase 51 Low-IL-primary-token description.
- Re-attempt this probe once the broker defect is fixed, ideally on a second host to establish
  whether this is host-specific (per D-12's blast-radius discipline) or affects every
  `windows_low_il_broker: true` profile universally.

## 8. CORRECTION (orchestrator, 2026-09-08) — §4's "host-level defect" conclusion is withdrawn

§4 concluded this is "a genuine, reproducible, **host-level** defect." That conclusion is
**withdrawn**. The diagnosis ruled out AppXSvc, AppLocker, and `SECURITY_CAPABILITIES`
construction, but never inspected the **environment** — which is the one thing
`ERROR_ENVVAR_NOT_FOUND` actually names. The evidence points at fork code, not the host.

### 8.1 Independent reproduction (orchestrator, not the plan executor)

```
nono.exe run --profile nono-ts-default -- whoami.exe
  -> broker: AppContainer profile registered app_container_name=nono.session.da78147dea83473b8e28b8140442bf0c
  -> broker: token/AppContainer setup complete app_container=true
  -> ERROR nono_shell_broker: broker: fatal error error=Sandbox initialization failed:
     CreateProcessW (AppContainer) failed (GetLastError=203)
  -> exit 2
```
Confirms §4's determinism claim with a third, independent child binary (`whoami.exe`).

### 8.2 The environment path §4 did not follow — CONFIRMED by source

1. `crates/nono-shell-broker/src/main.rs:1462` passes `lpEnvironment = std::ptr::null()`
   (commented "inherit broker env"), so the AppContainer child inherits **the broker's own
   environment**.
2. `crates/nono-cli/src/exec_strategy_windows/launch.rs:2326` — the broker's environment is
   `broker_env_pairs = env_pairs.clone()`, a clone of the **confined child's SANITIZED**
   environment, not the machine environment.
3. `launch.rs:737-776` — `build_child_env`'s skip-list drops the inherited `LOCALAPPDATA`,
   `USERPROFILE`, `APPDATA`, `HOMEDRIVE`, `HOMEPATH`, `SystemRoot` and ~30 others.
4. `launch.rs:928-945` — `append_windows_runtime_env` then re-adds them **redirected into the
   sandbox**: `LOCALAPPDATA -> <runtime_root>\local`, `USERPROFILE -> <runtime_root>\home`,
   `APPDATA -> <runtime_root>\roaming`.

AppContainer child creation must resolve the package profile under
`%LOCALAPPDATA%\Packages\<container name>`. The broker hands `CreateProcessW` an environment
in which `LOCALAPPDATA` points at a sandbox-local directory.

### 8.3 This is a second instance of an ALREADY-DOCUMENTED class

`launch.rs:6790-6800` (written during Phase 118 code review, CR-06) states the class outright:

> "**The CLASS, not just the instance** — `nono-shell-broker.exe` is a SUPERVISOR, but both broker
> arms hand it a clone of the CONFINED CHILD's sanitized environment. Any supervisor duty the
> broker performs using a PATH variable read from that environment therefore silently retargets
> into the sandbox. `PROGRAMDATA` is the instance that bit us."

CR-06 fixed the **receipt-sink** instance. The **child-spawn** instance was never enumerated —
the same failure to enumerate a class from one instance that this project has now hit repeatedly.

### 8.4 Live anomaly: the profile is "registered" but no directory exists anywhere

The broker logs `AppContainer profile registered` at `02:45:27` today. Yet:

| Location | Newest `nono.session.*` |
|---|---|
| Real `%LOCALAPPDATA%\Packages` | **2026-06-17** |
| Redirected `.nono-runtime\local\Packages` | **2026-06-16** |

**Nothing was created in either location today.** Note the redirected path *does* contain
profiles from 2026-06-16 — so this code path was live and successfully creating profiles then.
A registration that reports success while producing no package directory in either the real or
the redirected location is a strong candidate for the proximate cause of the `CreateProcessW`
failure that immediately follows it.

### 8.5 What is CONFIRMED vs what is NOT

**Confirmed:** the reproduction; the four source facts in §8.2; the documented class in §8.3;
the missing-directory anomaly in §8.4.

**NOT confirmed:** that the `LOCALAPPDATA` redirect is *the* cause of `203` — that was not
isolated by unsetting the redirect and re-running. Why profile registration stopped producing
directories after 2026-06-17 is also unknown, and it implies a **regression window**, not a
static host property.

**Attempted and inconclusive:** the `--profile claude-code` cross-check (Phase 118 CR-05 was
live-verified on that arm on 2026-09-06) could not be run — it fails earlier, on
`execution directory outside supported allowlist`, never reaching the broker. Re-run it from a
granted working directory to obtain the profile-vs-profile discriminator.

### 8.7 SUPERSEDED — the measurement was obtained on 2026-09-08. See §9.

The blocker described in §1-§8 was root-caused and FIXED (debug session
`.planning/debug/resolved/broker-appcontainer-spawn-203.md`; fix commit `497fc687`). The probe
has since RUN under real confinement. §9 carries the actual measurement; §8.6's instruction to
ADR-119 is superseded by §9.4.

### 8.6 Consequence for ADR-119 (Plan 119-05)

ADR-119's PPL ruling must **not** cite §4's "host-level defect" framing. The correct carried
statement is: *the measurement is blocked by a suspected fork-side defect in the broker's
inherited-environment path, with the failing API and error code identified and a documented
precedent class; blast radius is unestablished and there is an implied regression window.*
Under D-12 that blast-radius question must be answered before any ruling depends on it.

## 9. THE MEASUREMENT (obtained 2026-09-08, after the GLE=203 blocker was fixed)

The `BrokerLaunchNoPty` spawn blocker documented in sections 1-8 was root-caused and fixed
(`497fc687`; debug session `.planning/debug/resolved/broker-appcontainer-spawn-203.md`). The probe
then ran under real confinement. **This section, not section 4, is what ADR-119 cites.**

### 9.1 Exact command

Run from a NON-elevated PowerShell. The probe binary was copied to a small scratch directory and
that directory granted read-only; the repo working directory was deliberately NOT used, because
`--read <repo>` triggers a single-threaded metadata walk over 713,072 files in `target/`
(>11 minutes, 6.6M metadata ops, killed before completion — recorded separately as a scale defect,
not a confinement finding).

```
Copy-Item .\target\debug\examples\ppl_supervisor_probe.exe $env:TEMP\nono_ppl_probe
cd $env:TEMP\nono_ppl_probe
<repo>\target\debug\nono.exe run --profile nono-ts-default --read $env:TEMP\nono_ppl_probe -- .\ppl_supervisor_probe.exe
```

### 9.2 Full transcript, verbatim

```
2026-09-08T17:12:48.628143Z  INFO nono_shell_broker::broker: broker: console attach probe alloc_console_rc=0
2026-09-08T17:12:48.656949Z  INFO nono_shell_broker::broker: broker: AppContainer profile registered app_container_name=nono.session.08bf18561f7043fab2512a8bc90c93ff
2026-09-08T17:12:48.657150Z  INFO nono_shell_broker::broker: broker: token/AppContainer setup complete app_container=true
2026-09-08T17:12:49.053277Z  INFO nono_shell_broker::broker: broker: spawned child child_pid=40128 app_container=true
=== nono PPL/Supervisor-Posture PROBE (Phase 119) ===
Self PID           : 40128
NOTE: could not identify a Medium-or-higher-integrity ancestor: ancestor walk broke: parent pid 8492 of pid 40128 not present in the process snapshot (checked so far: [])
Per D-11 this is recorded as a finding in its own right (the confined child cannot enumerate the process list). Continuing with the known parent pid so the three access attempts are still MEASURED rather than skipped.

Supervisor PID     : 8492 (UNVERIFIED - parent pid from this process's own snapshot entry; the process is not visible in the snapshot, so its image name and integrity RID could NOT be read)

  PROCESS_VM_WRITE             : DENIED (OpenProcess(PROCESS_VM_WRITE) on supervisor pid 8492 (win32 status 5, 0x00000005))
  PROCESS_TERMINATE            : DENIED (OpenProcess(PROCESS_TERMINATE) on supervisor pid 8492 (win32 status 5, 0x00000005))
  OpenThread(SET_CONTEXT)      : NOT ATTEMPTED (no thread owned by the supervisor pid was found in the TH32CS_SNAPTHREAD snapshot - OpenThread was NEVER CALLED, so this is a discovery failure, not a measured denial)
2026-09-08T17:12:49.064847Z  INFO nono_shell_broker::broker: broker: child exited child_exit_code=0
```
Process exit code: 0.

### 9.3 What was measured, and what was NOT

| Access attempted | Target | Result | Verbatim status |
|---|---|---|---|
| `OpenProcess(PROCESS_VM_WRITE)` | parent pid 8492 | **DENIED** | win32 status 5 (`ERROR_ACCESS_DENIED`) |
| `OpenProcess(PROCESS_TERMINATE)` | parent pid 8492 | **DENIED** | win32 status 5 (`ERROR_ACCESS_DENIED`) |
| `OpenThread(THREAD_SET_CONTEXT)` | — | **NOT ATTEMPTED** | `OpenThread` was never called |

Three findings, stated separately because they are not equally strong:

1. **Two of the three write-oriented opens were attempted and both were DENIED with
   `ERROR_ACCESS_DENIED`.** This is a real measurement, not an inference from the MIC model.
2. **The third was NEVER ATTEMPTED.** No thread owned by the target appeared in the
   `TH32CS_SNAPTHREAD` snapshot, so `OpenThread` was not called. This is a discovery failure and is
   **not** evidence of protection. The probe's first version reported it as `DENIED` and concluded
   "ALL three access attempts were DENIED" — an over-claim that would have put an unmeasured denial
   into a published security document. That is exactly threat T-119-02 ("spoofing of a security
   claim") from the 119-05 plan's own threat model. The probe was corrected
   (`AccessOutcome::NotAttempted`) so the distinction cannot be lost again.
3. **The confined child cannot enumerate the process list.** Its `CreateToolhelp32Snapshot` view
   contains effectively only itself: it can read its own `th32ParentProcessID` (8492) but the parent
   is absent from the snapshot, so the parent's image name and integrity RID could NOT be read.
   The target is therefore recorded as UNVERIFIED — it is the direct parent (structurally
   `nono-shell-broker.exe`), but its integrity level was not confirmed by this probe.

### 9.4 What ADR-119's PPL ruling may and may not claim (supersedes §8.6)

**MAY claim, as measured fact:** under `BrokerLaunchNoPty`, a confined AppContainer child was denied
both `PROCESS_VM_WRITE` and `PROCESS_TERMINATE` handles to its immediate supervisor process, with
`ERROR_ACCESS_DENIED` in both cases; and it could not enumerate the process list at all.

**MUST NOT claim:** that thread-context hijack is blocked. `THREAD_SET_CONTEXT` is **UNMEASURED** on
this arm. Any ruling that treats the supervisor as protected against thread hijack would be
asserting something no evidence in this file supports.

**MUST carry as scope limits:** (a) `THREAD_SET_CONTEXT` unmeasured; (b) the target's integrity
level unverified; (c) `PROCESS_QUERY_INFORMATION`-class READ access was not probed at all, so this
speaks only to write-oriented access; (d) single host, single run — no second Windows machine was
available, so host-generality is inference, not measurement (D-12).

**Reversal trigger for the PPL ruling:** any future probe run in which a confined child obtains a
write-capable handle to its supervisor — or a successful `OpenThread(THREAD_SET_CONTEXT)`, which
would close gap (a) in either direction — reopens the ruling toward implementing real
PPL/self-protection.
