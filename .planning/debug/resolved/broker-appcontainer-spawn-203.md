---
slug: broker-appcontainer-spawn-203
status: resolved
trigger: "nono-shell-broker's CreateProcessW(AppContainer) fails deterministically with GetLastError=203 (ERROR_ENVVAR_NOT_FOUND), so no confined child ever spawns on the BrokerLaunchNoPty arm"
created: 2026-09-08
updated: 2026-09-08
severity: high
blocks: "Phase 119 Wave 2 (Plan 119-05 / ADR-119's PPL ruling requires a measurement this failure prevents)"
---

# Debug: broker AppContainer spawn fails GLE=203

## Symptoms

**Expected behavior**
`nono run --profile nono-ts-default -- <binary>` selects `WindowsTokenArm::BrokerLaunchNoPty`,
`nono-shell-broker.exe` registers a per-run AppContainer profile and spawns the confined
(lowbox) child, which runs to completion.

**Actual behavior**
The broker registers the AppContainer profile, logs `token/AppContainer setup complete
app_container=true`, then its own `CreateProcessW` fails. The confined child NEVER SPAWNS.
Process exits 2. No child output, no `child exited` line.

**Error message (verbatim)**
```
2026-09-08T02:45:27.221478Z  INFO nono_shell_broker::broker: broker: AppContainer profile registered app_container_name=nono.session.da78147dea83473b8e28b8140442bf0c
2026-09-08T02:45:27.221655Z  INFO nono_shell_broker::broker: broker: token/AppContainer setup complete app_container=true
2026-09-08T02:45:27.250122Z ERROR nono_shell_broker: broker: fatal error error=Sandbox initialization failed: CreateProcessW (AppContainer) failed (GetLastError=203)
nono-shell-broker: Sandbox initialization failed: CreateProcessW (AppContainer) failed (GetLastError=203)
```
`203` = `ERROR_ENVVAR_NOT_FOUND`.

**Timeline**
Unknown start. **A regression window is implied, not a static host property** — see Evidence E4.
This arm demonstrably worked in June 2026.

**Reproduction (verified, deterministic, ~260ms–2s)**
From **PowerShell** (NOT git-bash/MSYS — broker launches fail `GLE=87` there):
```
Remove-Item Env:PWD -ErrorAction SilentlyContinue
.\target\debug\nono.exe run --profile nono-ts-default -- whoami.exe
```
Reproduced with three independent child binaries (`ppl_supervisor_probe.exe`, `cmd.exe`,
`whoami.exe`), so it is not specific to any target binary.

## Evidence

- timestamp: 2026-09-08 — **E1. The failing call site is precisely identified.**
  `crates/nono-shell-broker/src/main.rs:1455-1467` — `CreateProcessW` with
  `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` (empty-capability lowbox
  `SECURITY_CAPABILITIES{ AppContainerSid, Capabilities: null, CapabilityCount: 0 }` built at
  `main.rs:1337-1343`) and `CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT`.
  `GetLastError()` immediately after `created == 0` returns 203.

- timestamp: 2026-09-08 — **E2. Already ruled out by Plan 119-02's executor** (do not redo):
  probe-specific causes (3 independent child binaries fail identically); `SECURITY_CAPABILITIES`
  construction reviewed, correctly lifetime-scoped, no bug found by inspection; AppXSvc is
  Running/Automatic; `%LOCALAPPDATA%\Packages` exists with 149 entries so AppContainer is not
  wholesale disabled; `Get-AppLockerPolicy -Effective` returns no rule collections.
  This is a NEW failure signature — the two previously-resolved AppContainer-spawn classes in
  `.planning/debug/resolved/wfp-write-restricted-0142.md` were `GetLastError=2`
  (`ERROR_FILE_NOT_FOUND`, unregistered profile) and an ancestor-traverse/read-grant class.
  Neither root cause matches `ERROR_ENVVAR_NOT_FOUND`.

- timestamp: 2026-09-08 — **E3. The environment path (LEADING HYPOTHESIS, traced by source,
  NOT yet isolated empirically).** `ERROR_ENVVAR_NOT_FOUND` names the environment, and the
  original 119-02 diagnosis never inspected it. Chain:
  1. `crates/nono-shell-broker/src/main.rs:1462` passes `lpEnvironment = std::ptr::null()`
     ("inherit broker env"), so the AppContainer child inherits **the broker's own environment**.
  2. `crates/nono-cli/src/exec_strategy_windows/launch.rs:2326` — the broker's environment is
     `broker_env_pairs = env_pairs.clone()`, a clone of the **confined child's SANITIZED**
     environment, NOT the machine environment.
  3. `launch.rs:737-776` — `build_child_env`'s skip-list drops inherited `LOCALAPPDATA`,
     `USERPROFILE`, `APPDATA`, `HOMEDRIVE`, `HOMEPATH`, `SystemRoot` and ~30 others.
  4. `launch.rs:928-945` — `append_windows_runtime_env` re-adds them **redirected into the
     sandbox**: `LOCALAPPDATA -> <runtime_root>\local`, `USERPROFILE -> <runtime_root>\home`,
     `APPDATA -> <runtime_root>\roaming`.
  AppContainer child creation must resolve the package profile under
  `%LOCALAPPDATA%\Packages\<container name>`.

- timestamp: 2026-09-08 — **E4. Live anomaly: profile "registered" but NO directory created
  anywhere.** The broker logs `AppContainer profile registered` at 02:45:27 on 2026-09-08, yet:
  | Location | Newest `nono.session.*` |
  |---|---|
  | Real `%LOCALAPPDATA%\Packages` | 2026-06-17 |
  | Redirected `.nono-runtime\local\Packages` | 2026-06-16 |
  Nothing was created in **either** location. Note the redirected path DOES contain profiles from
  2026-06-16, proving this code path was live and successfully creating profiles then. A
  registration reporting success while producing no package directory in either location is the
  strongest lead for the proximate cause of the `CreateProcessW` that immediately follows.

- timestamp: 2026-09-08 — **E5. This is a second instance of an ALREADY-DOCUMENTED class.**
  `launch.rs:6790-6800`, written during Phase 118 code review (CR-06), states:
  "**The CLASS, not just the instance** — `nono-shell-broker.exe` is a SUPERVISOR, but both broker
  arms hand it a clone of the CONFINED CHILD's sanitized environment. Any supervisor duty the
  broker performs using a PATH variable read from that environment therefore silently retargets
  into the sandbox. `PROGRAMDATA` is the instance that bit us."
  CR-06 fixed only the **receipt-sink** instance. The **child-spawn** instance was never enumerated.

- timestamp: 2026-09-08 — **E7. MEASURED: the broker's inherited environment has NO
  `LOCALAPPDATA` AT ALL.** Temporary instrumentation added immediately before the failing
  `CreateProcessW` (broker `main.rs`), built and run from PowerShell against the verified
  reproduction. Probe output:
  ```
  LOCALAPPDATA=<ABSENT>  USERPROFILE=<ABSENT>  APPDATA=<ABSENT>
  TEMP=<ABSENT>  TMP=<ABSENT>  HOMEDRIVE=<ABSENT>  HOMEPATH=<ABSENT>
  PROGRAMDATA=<ABSENT>  ALLUSERSPROFILE=<ABSENT>  PUBLIC=<ABSENT>
  SystemRoot=C:\Windows   windir=C:\Windows   SystemDrive=C:\Windows\System32
  PATH=<present>  PATHEXT=<present>  COMSPEC=<present>
  NoDefaultCurrentDirectoryInExePath=<present>
  ```
  The present set is EXACTLY the set `append_windows_runtime_env` pushes at
  `launch.rs:898-922`, i.e. everything BEFORE its early return; the absent set is exactly
  what it pushes at `launch.rs:928+`, i.e. everything AFTER it. This proves
  `choose_windows_runtime_root(config)` returned `None` and the
  `let Some(runtime_root) = ... else { return; }` at **`launch.rs:924-926`** fired.
  E3's hypothesis was directionally right but WRONG on mechanism: the variables are not
  "redirected into the sandbox" here — they are **absent entirely**, because
  `build_child_env`'s skip-list (`launch.rs:737-776`) already dropped the inherited copies
  and the re-add never ran.

- timestamp: 2026-09-08 — **E8. Single-variable perturbation: it is `LOCALAPPDATA`, and ONLY
  `LOCALAPPDATA`.** A `NONO_DEBUG203_SET` seam set individual vars on the broker's env
  immediately before the spawn. Same host, same binary, same profile, same command:
  | Case | var set | result |
  |---|---|---|
  | B0 | (none — baseline) | `GetLastError=203` |
  | B1 | `LOCALAPPDATA` | **`child exited code=0`** |
  | B2 | `USERPROFILE`   | `GetLastError=203` |
  | B3 | `APPDATA`       | `GetLastError=203` |
  | B4 | `TEMP` + `TMP`  | `GetLastError=203` |
  `LOCALAPPDATA` alone flips the outcome. Note `SystemDrive` stayed wrong in BOTH the failing
  and the succeeding runs, so E12 is independent of this failure.

- timestamp: 2026-09-08 — **E9. The discriminator is CAPABILITY SHAPE, not host state (D-12
  blast radius).** Same host, same binary, same profile, same cwd; only the grant flags vary:
  | Case | grant | broker's `LOCALAPPDATA` | result |
  |---|---|---|---|
  | D0 | none                | `<ABSENT>` | `GetLastError=203` |
  | D1 | `--read <dir>`  (read-only) | `<ABSENT>` | `GetLastError=203` |
  | D2 | `--allow <dir>` (read+write) | `...\.nono-runtime\local` | **exit 0** |
  | D3 | `--write <dir>` (write-only) | `...\.nono-runtime\local` | **exit 0** |
  Corroborated by code: `runtime_state_dir` (`crates/nono/src/sandbox/windows.rs:3306-3331`)
  returns `None` iff `policy.unsupported` is non-empty OR no rule satisfies
  `source.is_user_intent() && access.contains(Write)`. That predicate reads only the compiled
  capability policy — it contains no host-dependent input. **This is product behavior on every
  Windows host, not a property of this machine.** The June 2026 successes (E4) were writable-grant
  launches; the artifacts `.nono-runtime\local\Packages\nono.session.*` are exactly the D2/D3 shape.

- timestamp: 2026-09-08 — **E10. FALSIFIES the fix shape the Constraints section prescribes.**
  Constraint "separate the environment the broker needs to create/resolve a lowbox from the
  environment the confined child inherits" was tested directly: the broker's OWN process env was
  given a valid `LOCALAPPDATA`, while an EXPLICIT child env block (`lpEnvironment` != NULL, with
  `CREATE_UNICODE_ENVIRONMENT`) was built that OMITS it.
  Result: **`GetLastError=203` — still fails.** Control (same explicit block, broker env also
  lacking the var) also fails. Compare E8/B1 (var in the env the child INHERITS) → succeeds.
  Conclusion: `CreateProcessW` + `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` resolves
  `LOCALAPPDATA` from **the environment block the CHILD will receive**, not from the creating
  process's environment. **The prescribed separation is not implementable.** Any fix MUST put a
  `LOCALAPPDATA` into the confined child's own environment.

- timestamp: 2026-09-08 — **E11. The required value is INERT at spawn time — nothing is
  resolved, validated, or created.** With `LOCALAPPDATA` set to each of:
  | Value | result | on-disk effect |
  |---|---|---|
  | a GUID path that does not exist | **exit 0** | path still does NOT exist afterwards |
  | an existing empty directory | **exit 0** | directory still EMPTY afterwards |
  | the bare string `not-a-path` (not a path at all) | **exit 0** | nothing created |
  So Windows requires only that the NAME be PRESENT in the child's block. It does not read the
  target, does not create `%LOCALAPPDATA%\Packages\<container>` at spawn, and does not fail on a
  non-existent or syntactically invalid value. (The June `Packages\nono.session.*` directories in
  `.nono-runtime\local` were therefore materialised LATER by the running child / AppContainer
  runtime, not by `CreateProcessW`.) **Consequence: a fix does not have to hand the child any real
  or usable storage — it only has to define the name.**

- timestamp: 2026-09-08 — **E12. SEPARATE PRE-EXISTING DEFECT found while measuring (not the
  cause of this bug).** `launch.rs:915-918` sets `SystemDrive` to `windows_system32` —
  measured live as `SystemDrive=C:\Windows\System32`. The correct value is the drive
  (`C:`). Present in both failing and succeeding runs, so it is independent of GLE=203.
  Dates back to the original Windows implementation (`13f9ca3c`), not a regression.
  Recorded for separate disposition; deliberately NOT fixed in this session.

- timestamp: 2026-09-08 — **E13. E4's "registered but no directory" anomaly is explained and is
  NOT an anomaly.** `create_app_container_profile` returns an `AppContainerProfile` RAII guard
  whose `Drop` calls `DeleteAppContainerProfile` at the end of the broker's `run`
  (`nono-shell-broker/src/main.rs:1178-1189`, and the guard's own doc). The package directory is
  therefore removed on every run, success or failure. Registration was genuinely succeeding
  (`hr == 0`); no `ERROR_ALREADY_EXISTS` misreporting is involved. This lead is closed.

- timestamp: 2026-09-08 — **E6. Inconclusive cross-check.** Phase 118 CR-05 was live-verified on
  the AppContainer arm with `-p claude-code` (`app_container=true`) on **2026-09-06**, two days
  before this failure. An attempt to re-run that comparison failed EARLIER, at
  `Platform not supported: ... (execution directory outside supported allowlist)`, never reaching
  the broker. Re-run it **from a granted working directory** to obtain the profile-vs-profile
  discriminator — different profiles produce different capability grants and therefore different
  `append_windows_runtime_env` redirects, so this may be profile-dependent rather than universal.

## Eliminated

- hypothesis: "probe-binary-specific (build, argv, or containing-directory DACL/label residue)"
  — eliminated by E2: three independent child binaries fail identically at the same call site.
- hypothesis: "AppContainer wholesale disabled on this host" — eliminated by E2 (AppXSvc Running,
  149 existing package profiles).
- hypothesis: "AppLocker rule blocking the lowbox spawn" — eliminated by E2 (no effective rules).
- hypothesis: "same root cause as the historical `GetLastError=2` unregistered-profile class or the
  ancestor-traverse/read-grant class" — eliminated by E2 (different error code, both previously
  root-caused and resolved).
- hypothesis (E3, the prior leading one): "the variables are REDIRECTED into `<runtime_root>` and
  the redirected value is what breaks the lowbox" — **eliminated by E7**: they are not redirected,
  they are ABSENT. A redirected value is in fact the WORKING configuration (E9/D2, D3).
- hypothesis (E4): "`CreateAppContainerProfile` reports success via a return code that also covers
  `ERROR_ALREADY_EXISTS`, so the profile was never really created" — **eliminated by E13**: the
  directory is deleted by the RAII guard's `Drop` on every run; registration returned `hr == 0`.
- hypothesis: "`SystemDrive=C:\Windows\System32` (E12) causes the lowbox spawn to fail" —
  **eliminated by E8**: `SystemDrive` was equally wrong in the runs that SUCCEEDED.
- hypothesis: "host-specific state (this machine only)" — **eliminated by E9**: the discriminator
  is the capability set's shape, evaluated by a predicate with no host-dependent input; flipping
  one grant flag flips the outcome deterministically on this same host.
- hypothesis (Constraints section's prescribed fix shape): "give the BROKER the `LOCALAPPDATA` it
  needs while keeping it out of the confined child's environment" — **eliminated by E10**: Windows
  reads the variable from the child's own env block, so the separation cannot exist.

## Current Focus

status: **RESOLVED 2026-09-08.** Option A implemented, verified end-to-end, perturbation-proved in
  both directions, and landed in three atomic commits (`e1f7bf77`, `497fc687`, `2c9d59dd`) on
  `milestone/v2.13-carryforward-closeout`. See `## Resolution` for the full record.
  Historical state of this section, preserved for the audit trail, follows.

historical_status: **ROOT CAUSE CONFIRMED. Fix direction is BLOCKED on an operator decision** — the fix shape
  this file's own Constraints section prescribes has been empirically falsified (E10), and the
  remaining options differ in security posture, not just implementation.

reasoning_checkpoint:
  hypothesis: >
    `CreateProcessW` + `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` fails
    `ERROR_ENVVAR_NOT_FOUND` (203) because the confined child's environment block contains no
    `LOCALAPPDATA` entry at all. It is absent because `build_child_env`'s skip-list
    (`launch.rs:737-776`) drops the inherited copy, and the code that re-adds it
    (`append_windows_runtime_env`, `launch.rs:928+`) is short-circuited by the early return at
    `launch.rs:924-926` whenever `choose_windows_runtime_root` yields `None` — which happens
    whenever the capability set contains no user-intent WRITABLE directory rule.
  confirming_evidence:
    - "E7: measured live — LOCALAPPDATA/USERPROFILE/APPDATA/TEMP/TMP all <ABSENT>; the present
       set is exactly what is pushed BEFORE launch.rs:924 and the absent set exactly what is
       pushed after it."
    - "E8: setting LOCALAPPDATA alone (and no other variable) turns GLE=203 into child exit 0."
    - "E9: on one host/binary/profile/cwd, --read (read-only) => 203, --allow / --write => exit 0;
       runtime_state_dir's predicate has no host-dependent input."
    - "E11: the value is inert — a nonexistent path, an empty dir, and the bare string
       'not-a-path' all spawn successfully and materialise nothing."
  falsification_test: >
    Setting ONLY `LOCALAPPDATA` (leaving every other absent variable absent and leaving the known-
    wrong `SystemDrive` untouched) would have to leave the failure in place. It did not — B1
    spawned and exited 0. Conversely, supplying the variable to the broker but withholding it from
    the child's block (E10) would have to succeed if the broker were the consumer. It failed.
  fix_rationale: >
    NOT YET CHOSEN — see the open decision below. Any fix must put a `LOCALAPPDATA` name into the
    CONFINED CHILD's own environment (E10 proves no other placement works). E11 proves the value
    need not be real, resolvable, or writable, so a fix need not grant the child any storage.
  blind_spots:
    - "Only x64 Win11 build 26200, non-elevated, one host was measured. The 203 itself was not
       re-observed on a second host or on an elevated session."
    - "`nono-ts-wfp-test-*` (workdir.access=none) is stopped by an EARLIER gate on this host
       ('execution directory outside supported allowlist'), so 203 was inferred structurally for
       those two profiles, not observed."
    - "Only the AppContainer arm (BrokerLaunchNoPty) was measured. The PTY arm (BrokerLaunch)
       inherits the same LOCALAPPDATA-absent environment but creates no lowbox, so it does not
       hit 203 — whether its absent TEMP/TMP/APPDATA causes separate breakage was not tested."
    - "The knock-on effect of a child running with LOCALAPPDATA pointing at an unusable path was
       not exercised beyond whoami.exe / cmd.exe."

next_action: NONE — session resolved and archived. Two follow-ups are RECORDED, NOT BLOCKING:
  (a) blind spot still open — the PTY arm (`BrokerLaunch`) inherits the same
      `LOCALAPPDATA`-less environment but creates no lowbox, so it never hit 203; whether its
      absent `TEMP`/`TMP`/`APPDATA` causes separate breakage was not tested, and this fix
      deliberately did not widen the no-storage branch beyond the one variable the operator
      ruled on;
  (b) E6's profile-vs-profile cross-check (`-p claude-code` from a granted working directory)
      was never re-run; the fix is profile-independent by construction (it sits in the shared
      `append_windows_runtime_env` branch), so this is confirmatory only.

## Constraints (read before acting)

- **Run every live check from PowerShell.** git-bash/MSYS broker launches fail `GLE=87` — that is a
  harness artifact, not a finding. `Remove-Item Env:PWD` first.
- **This session is NON-ELEVATED.** `icacls /setowner` is a no-op; elevated-ownership behavior is
  not reproducible locally.
- **Blast radius MUST be established (D-12) before any fix-or-record branch.** This may affect every
  `windows_low_il_broker: true` profile, not just this host. Do NOT conclude "this host only"
  without evidence distinguishing host state from product behavior — that exact framing was already
  asserted once for this bug and had to be formally withdrawn (commit `80776c1c`). "I could not
  reproduce it elsewhere" is not evidence of host-specificity.
- **Do not restore a redirected variable blindly.** `launch.rs:1244-1251` warns that the
  `PROGRAMDATA` redirect is load-bearing precisely BECAUSE the broker spawns with
  `lpEnvironment = NULL` — the broker's environment IS the confined child's environment. Un-redirecting
  a variable to fix the spawn could hand the confined child a real user path and weaken confinement.
  Any fix must separate "environment the broker needs to spawn a lowbox" from "environment the
  confined child inherits". State the security consequence of whatever fix is proposed.
- **Test-selector discipline.** `-p nono` / `-p nono-cli` do NOT resolve (real names:
  `nono-sandbox`, `nono-sandbox-cli`); `nono-cli` has no lib target. A wrong selector exits 0 having
  run ZERO tests. Assert exit 0 AND >= 1 test run.
- **SDK STATE.md writers are BANNED (D-24).** Hand-Edit `.planning/STATE.md` only.
- **DCO sign-off on every commit:** `Signed-off-by: Oscar Mack Jr <oscar.mack.jr@gmail.com>`

## Open Decision (operator call — do not implement unilaterally)

E10 removes the "keep it out of the child's env" escape hatch: the confined child's own
environment block MUST contain a `LOCALAPPDATA` entry or the lowbox cannot be created. So the
question is no longer *whether* the child gets one, but *what it points at* — and that is a
policy call about the sandbox's synthetic filesystem view, with materially different postures:

- **Option A — synthetic sentinel (recommended).** In the `runtime_root == None` branch of
  `append_windows_runtime_env`, still export `LOCALAPPDATA` pointing at a per-launch path that is
  granted by no capability and is deliberately NOT passed to the `create_dir_all` loop at
  `launch.rs:1084-1091`.
  *Security consequence:* grants nothing. E11 proves the value is never resolved at spawn and
  nothing is materialised, and the child has zero writable capability by construction in this
  branch, so the path is denied by the enforcement layer regardless. Truthfully represents
  "this sandbox has no writable storage". Residual: the child can READ the sentinel string, and
  the sentinel must be chosen so the supervisor (Medium IL, unrestricted) cannot accidentally
  create it — a predictable shared path is squattable by a Medium-IL sibling.
- **Option B — reach the existing low-IL fallback.** `choose_windows_runtime_root` already has a
  `%LOCALAPPDATA%\Temp\Low\nono\<label>` fallback (`launch.rs:1111-1119`) that the `?` on
  `launch.rs:1100` makes unreachable. **REJECT.** `prepare_low_integrity_runtime_root` labels that
  directory `(OI)(CI)L`, i.e. Low-IL WRITABLE — it would hand real writable storage to a child
  whose policy grants none, and it leaks the real username into the sandbox. This is the
  confinement-weakening trap the Constraints section warned about.
- **Option C — fail closed with a real diagnostic.** Detect at launch that the AppContainer arm
  was selected with no resolvable runtime root and refuse, replacing the opaque `GetLastError=203`.
  *Security consequence:* none (strictly fail-secure), but it makes read-only confinement
  permanently impossible on the Windows broker arm and leaves Phase 119 Wave 2 blocked.
- **Option D — auto-grant a per-launch runtime root whenever the broker arm is selected.** A
  change to the capability model (the sandbox implicitly grants itself storage). Out of scope for
  a defect fix; would need its own ADR.

Orthogonal but worth folding into whichever option is chosen: the `GetLastError=203` surface
should get a `diagnostic_code`/`remediation` mapping so this never again presents as an
uninterpretable Win32 code.

## OPERATOR DECISION — 2026-09-08: Option A (synthetic sentinel) — RULED, implement it

Operator selected **Option A**. Option B is formally REJECTED for the reason stated above
(Low-IL writable storage handed to a child whose policy grants none, plus username leakage).
Options C and D are not taken.

Implementation requirements, binding:

1. In the `runtime_root == None` branch of `append_windows_runtime_env`, export `LOCALAPPDATA`
   pointing at a per-launch sentinel path. Do NOT pass it to the `create_dir_all` loop at
   `launch.rs:1084-1091`.
2. **The sentinel MUST be un-squattable.** This is the one residual the analysis named, so it is
   the part most likely to be done carelessly. A predictable shared path is creatable by a
   Medium-IL sibling process, which would turn a "grants nothing" sentinel into a real directory
   the confined child can reach. Make it per-launch and unpredictable, and state in a code comment
   why predictability is a security property here, not a style preference.
3. Do NOT restore or un-redirect any real user path. The confined child's environment IS the
   broker's environment (`lpEnvironment = NULL`), so anything added here reaches the sandbox.
4. Fold in the orthogonal `diagnostic_code`/`remediation` mapping for `GetLastError=203`.
5. Fix the separate pre-existing `SystemDrive` defect at `launch.rs:915-918` (currently
   `windows_system32.display()`, measured `C:\Windows\System32`; correct value is `C:`) as its own
   atomic commit, clearly labelled as an unrelated pre-existing bug rather than part of this fix.
6. **Regression test must pin the right gate.** Per the orchestrator verification section: a read
   grant on a scratch directory exercises the execution-directory ALLOWLIST gate (exit 1), not the
   203 path. The test must use a read grant covering the EXECUTION DIRECTORY, which is what
   actually reaches `CreateProcessW`. Perturbation-prove it: revert the fix, confirm the test
   fails with 203; restore, confirm it passes.
7. Verify the fix restores the posture end-to-end:
   `nono run --profile nono-ts-default --read <cwd> -- whoami.exe` must reach `child exited
   child_exit_code=0` (it currently exits 2 with `GetLastError=203`), and the writable-grant case
   (`--allow-cwd`) must remain unregressed.

## Resolution

root_cause: >
  `CreateProcessW` with `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` requires a `LOCALAPPDATA`
  entry to be PRESENT in the environment block the lowbox child will receive; when it is absent the
  call fails `ERROR_ENVVAR_NOT_FOUND` (203) before any child is created.
  On the `WindowsTokenArm::BrokerLaunchNoPty` arm the child's environment is built by
  `build_child_env` (`crates/nono-cli/src/exec_strategy_windows/launch.rs:731`), whose skip-list
  (`:737-776`) drops the inherited `LOCALAPPDATA`, and is re-added only by
  `append_windows_runtime_env` (`:861`) — which early-returns at **`:924-926`**
  (`let Some(runtime_root) = choose_windows_runtime_root(config) else { return; }`) BEFORE the
  re-add, having already pushed `PATH`/`PATHEXT`/`COMSPEC`/`SystemRoot`/`windir`/`SystemDrive`.
  `choose_windows_runtime_root` (`:1098`) returns `None` whenever
  `Sandbox::windows_filesystem_policy(...).preferred_runtime_dir(...)`
  (`crates/nono/src/sandbox/windows.rs:3306` `runtime_state_dir`) finds no rule satisfying
  `source.is_user_intent() && access.contains(Write)` — i.e. whenever the launch has NO writable
  directory grant. The broker then spawns with `lpEnvironment = NULL`
  (`crates/nono-shell-broker/src/main.rs:1462`), so the child inherits that
  `LOCALAPPDATA`-less environment and the lowbox spawn fails.
  Net: **read-only (and no-grant) confinement — the strictest posture — is the exact posture that
  cannot launch at all on the Windows AppContainer arm.**

blast_radius: >
  Product behavior on every Windows host, not host state (E9). Affects any
  `windows_low_il_broker: true` profile whose RESOLVED capability set contains no user-intent
  writable directory rule. The 5 shipped `workdir.access: readwrite` broker profiles
  (`aider`, `claude-code`, `copilot-cli`, `langchain-python`, `nono-ts-default`) hit it on every
  NON-INTERACTIVE run without `--allow-cwd`, because the CWD prompt is skipped and no writable rule
  is ever created — that is the default `nono-ts` `confinedRun` shape. The 2
  `workdir.access: none` profiles (`nono-ts-wfp-test-open`, `nono-ts-wfp-test-blocked`, the WFP-01
  gate profiles) can never produce a writable rule at all, though on this host they are stopped by
  an earlier execution-directory-allowlist gate before reaching the broker.

fix: >
  APPLIED 2026-09-08 per the operator ruling — Option A (synthetic sentinel). Three atomic
  commits on `milestone/v2.13-carryforward-closeout`:

  1. `e1f7bf77` fix(windows): set SystemDrive to the drive root, not System32.
     The SEPARATE PRE-EXISTING E12 defect, committed on its own and labelled as unrelated
     to the 203 bug. `launch.rs` no longer sets `SystemDrive` to
     `system_root.join("System32")`; it derives the volume from `system_root`'s path prefix
     (`C:`), with a `C:` fallback matching the existing `system_root` fallback.

  2. `497fc687` fix(windows): define a synthetic LOCALAPPDATA so read-only confinement can
     spawn. In `append_windows_runtime_env`'s `runtime_root == None` branch
     (`launch.rs`, the `choose_windows_runtime_root` early return), export `LOCALAPPDATA`
     — AND NOTHING ELSE — pointing at a per-launch synthetic sentinel produced by the new
     `windows_no_storage_localappdata_sentinel()`. Also folds in the
     `diagnostic_code`/`remediation` mapping for GLE=203.

  3. `2c9d59dd` test(windows): pin the GLE=203 lowbox-spawn regression at the right gate.

  SENTINEL SHAPE
    <%SystemRoot%>\nono-sandbox-no-writable-storage\<32 lowercase hex>\local
  e.g. `C:\Windows\nono-sandbox-no-writable-storage\9f3c…a41d\local`.

  WHY IT GRANTS NOTHING
    * E11 — the value is inert at spawn. Windows only requires the NAME to be defined; it
      resolves, validates and creates nothing. Verified again post-fix: after ~10 confined
      launches, `C:\Windows\nono-sandbox-no-writable-storage` does NOT exist.
    * The sentinel is deliberately NOT passed to the `create_dir_all` loop that materialises
      the granted-runtime-root tree.
    * No real user path is restored or un-redirected (operator requirement 3). The branch
      exports ONE variable; `TEMP`/`TMP`/`APPDATA`/`USERPROFILE`/`HOME` stay undefined, which
      the regression test's fact 6 pins.
    * The child has zero writable capability in this branch by construction, so the
      enforcement layer denies the path whatever it names.

  WHY IT IS UN-SQUATTABLE (operator requirement 2 — the one named residual)
    Two independent defences, both load-bearing, both documented in-code as SECURITY
    properties rather than style:
      1. Per-launch 128-bit `getrandom` nonce. Two launches never collide, so a Medium-IL
         sibling cannot pre-create or guess the path. Pinned by regression-test fact 4.
      2. Rooted under `%SystemRoot%`, which a NON-ELEVATED Medium-IL process cannot write
         into. Even a leaked nonce cannot be squatted without administrator rights. Pinned
         by regression-test fact 5.
    FAIL-CLOSED: if `getrandom` fails there is no unpredictable nonce to be had, so NOTHING
    is exported. The launch then fails with the (now interpretable) 203 rather than degrading
    to a predictable, squattable path.

  DIAGNOSTIC MAPPING (operator requirement 4)
    New LOCKED marker `nono::WINDOWS_APPCONTAINER_ENV_INCOMPLETE` in `crates/nono/src/error.rs`.
    `nono-shell-broker` embeds it in a self-explaining 203 message;
    `NonoError::diagnostic_code()` maps it to `ConfigurationError` (previously
    `SandboxDeniedPath`, which was actively misleading — no path is ever evaluated on this
    failure) and `NonoError::remediation()` maps it to `AllowCwd`, the empirically measured
    escape. A marker rather than a new enum variant keeps `NonoRemediation` — which is NOT
    `#[non_exhaustive]` and is mirrored in the C FFI — free of a shape change.
    Rendered live (perturbed build):
      "CreateProcessW (AppContainer) failed (GetLastError=203, ERROR_ENVVAR_NOT_FOUND): the
       environment block the AppContainer child would receive has no LOCALAPPDATA entry.
       Windows requires that name to be PRESENT in the block the lowbox child will receive —
       it reads it from the CHILD's environment, not the creating process's, and the broker
       spawns with lpEnvironment=NULL so the broker's environment IS the child's. No child was
       created; this is not a denied path. The supervisor normally supplies a synthetic
       per-launch value here even when the launch grants no writable storage. Workaround:
       re-run with a writable directory grant (e.g. --allow-cwd)."

  Option B remains formally REJECTED and was not implemented; C and D not taken.

verification: >
  ROOT CAUSE (unchanged, from the investigation): one-variable perturbation on a single
  host/binary/profile/cwd — absent `LOCALAPPDATA` => GLE=203 (B0, D0, D1, G1); present
  `LOCALAPPDATA` => child exits 0 (B1, D2, D3, G3).

  PERTURBATION PROOF OF THE FIX (operator requirement 6 — run both directions on this host,
  PowerShell, non-elevated, Win11 26200).

  The regression test pins the RIGHT gate. Per the orchestrator's correction, a read grant on
  a SCRATCH directory is stopped EARLIER by the execution-directory allowlist and never
  reaches `CreateProcessW`; only a read grant COVERING THE EXECUTION DIRECTORY reaches the
  203. The test therefore grants read on `current_dir` itself, and its fact 0 asserts
  `choose_windows_runtime_root(&config).is_none()` so it cannot pass vacuously by exercising
  the granted-runtime-root path.

  DIRECTION 1 — fix REVERTED (sentinel export replaced by
  `let _ = windows_no_storage_localappdata_sentinel(&system_root);`):
    unit:  `cargo test -p nono-sandbox-cli --bin nono read_only_grant_still_defines_localappdata`
           => FAILED, exit 101, 0 passed / 1 failed. Panic at launch.rs fact 1:
           "exactly one LOCALAPPDATA entry must reach the child env block; absent => the
            AppContainer spawn fails ERROR_ENVVAR_NOT_FOUND (203). got: []  left: 0 right: 1"
    live:  `nono run --profile nono-ts-default --read <cwd> -- whoami.exe`
           => "broker: fatal error error=Sandbox initialization failed: CreateProcessW
              (AppContainer) failed (GetLastError=203, ERROR_ENVVAR_NOT_FOUND) ...", EXIT 2.
           `--allow-cwd` in the same perturbed build still EXIT 0 — confirming the
           discriminator is exactly the capability shape (E9), not the build.

  DIRECTION 2 — fix RESTORED (`git checkout --`):
    unit:  same command => ok, exit 0, 1 passed / 0 failed.
           Whole module: `cargo test -p nono-sandbox-cli --bin nono env_filter_tests`
           => 8 passed; 0 failed.
    live:  see END-TO-END below.

  END-TO-END (operator requirement 7), from PowerShell with `Remove-Item Env:PWD`, a real
  console, and `whoami.exe` resolving to `C:\Windows\system32\whoami.exe`:
    `nono run --profile nono-ts-default --read <cwd> -- whoami.exe`
       BEFORE (HEAD, pre-fix): "broker: fatal error ... GetLastError=203", EXIT 2
       AFTER : "broker: spawned child child_pid=... app_container=true"
               "broker: child exited child_exit_code=0", stdout `twgglobal\omack`, EXIT 0
    `nono run --profile nono-ts-default --allow-cwd -- whoami.exe`
       UNREGRESSED: "broker: child exited child_exit_code=0", stdout `twgglobal\omack`, EXIT 0
    HARNESS NOTE: the `--allow-cwd` case was run from a small working directory. Run against
    this repo it takes >15 min because the writable grant triggers a rollback baseline
    snapshot of the multi-GB `target/` tree — a scale artifact of this checkout, not of the
    confined-spawn path, which is identical. The pre-fix repo-root run did reach
    `broker: child exited child_exit_code=0` before that snapshot dominated.

  RESIDUE CHECK: after all confined launches, `C:\Windows\nono-sandbox-no-writable-storage`
  does NOT exist — the sentinel is never materialised, as E11 predicted.

  CROSS-TARGET CLIPPY (CLAUDE.md mandatory; `error.rs` carries
  `#[cfg(target_os = "linux")]` arms and `launch.rs` lives under `exec_strategy_windows/`).
  Both gates RUN LOCALLY, both clean — Docker daemon was stopped and was STARTED rather than
  dispositioned PARTIAL, per the checklist's anti-pattern 5:
    `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`
       => "Finished `dev` profile ... in 3m 58s", LINUX_GNU_GATE_EXIT=0
    `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used`
       (SDKROOT verified `<unset>`) => "Finished `dev` profile ... in 39.43s",
       APPLE_DARWIN_GATE_EXIT=0

  VERIFY GATE (`make` is not installed on this host; equivalent cargo commands run directly):
    `cargo fmt --all -- --check`                                            => exit 0
    `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` => exit 0

  TEST COUNTS (selector discipline: `-p nono` / `-p nono-cli` do NOT resolve; `nono-cli` has
  no lib target, so its unit tests run under `--bin nono`. Every run below exited on a real
  result with >= 1 test executed — no silent zero-test pass):
    `cargo test -p nono-sandbox --lib`                    => 869 passed; 0 failed
    `cargo test -p nono-shell-broker`                     =>   2 passed; 0 failed
    `cargo test -p nono-sandbox-cli --bin nono env_filter_tests` => 8 passed; 0 failed
    `cargo test -p nono-sandbox-cli --bin nono` (full)    => 1740 passed; 9 failed; 2 ignored
      The same 9 failures, by name, occur at the pre-work baseline `e4fcc402`
      (1738 passed; 9 failed) — `config::tests::*` (poisoned ENV_LOCK cascade),
      `audit_session::tests::discover_sessions_does_not_warn_when_legacy_audit_root_is_empty`,
      `exec_strategy::labels_guard::tests::non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap`
      (documented D-31 non-elevated SeRestorePrivilege gap), and
      `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`.
      ZERO REGRESSIONS; the +2 delta in passes is exactly the two new tests. One extra
      failure seen in an earlier run
      (`output::tests::attestation_downgrade_banner_cold_vs_warm_dedup_marker_latency`,
      "warm dedup marker stat took 158.406ms, exceeding the generous 100ms sanity bound")
      was a machine-load timing flake and passes in isolation at HEAD.

files_changed:
  - crates/nono-cli/src/exec_strategy_windows/launch.rs   # SystemDrive fix; sentinel branch + windows_no_storage_localappdata_sentinel() + NO_WRITABLE_STORAGE_SENTINEL_DIR; 2 regression tests
  - crates/nono/src/error.rs                              # WINDOWS_APPCONTAINER_ENV_INCOMPLETE marker; diagnostic_code()/remediation() guard arms; mapping test
  - crates/nono/src/lib.rs                                # re-export the marker
  - crates/nono-shell-broker/src/main.rs                  # self-explaining GLE=203 message embedding the marker; ERROR_ENVVAR_NOT_FOUND import

## Orchestrator independent verification (2026-09-08)

Re-verified on a clean tree, without the session's instrumentation, before putting the decision
to the operator.

**CONFIRMED by source:** the early return at `launch.rs:924-926`
(`let Some(runtime_root) = choose_windows_runtime_root(config) else { return; };`) sits exactly
between the variables E7 measured as present (pushed at `:898-922`) and those measured as absent
(pushed at `:928+`). The mechanism is as reported.

**CONFIRMED by source AND measurement:** the side defect at `launch.rs:915-918` — `SystemDrive` is
set to `windows_system32.display()`, and E7's probe measured `SystemDrive=C:\Windows\System32`.
Correct value is `C:`. Pre-existing, present in both failing and succeeding runs.

**CONFIRMED live:** writable grant spawns. `nono run --profile nono-ts-default --allow-cwd --
whoami.exe` → `twgglobal\omack`, `broker: child exited child_exit_code=0`, exit 0.

**CORRECTION — the read-only failure has TWO distinct modes, not one.** The session reported
"`--read <dir>` → GLE=203". That is true only when the read grant COVERS THE EXECUTION DIRECTORY:

| Invocation | Where it fails | Exit |
|---|---|---|
| `--read <cwd>` (grant covers execution dir, nothing writable) | reaches broker → `CreateProcessW` → **GLE=203** | 2 |
| `--read <some other dir>` (execution dir not covered) | earlier, at `Platform not supported: execution directory outside supported allowlist` | 1 |

This does not change the root cause or the blast radius, but it matters for any regression test:
a test that grants read on a scratch directory will exercise the ALLOWLIST gate, not the 203 path,
and would pass while proving nothing. Pin the 203 with a read grant on the execution directory.
