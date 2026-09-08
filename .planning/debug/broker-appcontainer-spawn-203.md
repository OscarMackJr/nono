---
slug: broker-appcontainer-spawn-203
status: blocked-on-operator-decision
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

status: **ROOT CAUSE CONFIRMED. Fix direction is BLOCKED on an operator decision** — the fix shape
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

next_action: **Operator decision required** on which of the fix options below to take.
  Do not implement until ratified — see `## Open Decision`.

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

fix: NOT APPLIED — blocked on the operator decision in `## Open Decision` above.
verification: >
  Root cause verified by one-variable perturbation on a single host/binary/profile/cwd: absent
  `LOCALAPPDATA` => GLE=203 (B0, D0, D1, G1); present `LOCALAPPDATA` => child exits 0
  (B1, D2, D3, G3). All temporary instrumentation was reverted (`git checkout --`) and the
  clean-tree G1/G3 re-run reproduced the identical split, confirming no measurement artifact.
files_changed: [] # none — investigation only; working tree left clean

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
