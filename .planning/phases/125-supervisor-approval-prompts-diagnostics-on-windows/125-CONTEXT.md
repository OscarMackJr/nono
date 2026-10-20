# Phase 125: Supervisor Approval, Prompts, Diagnostics on Windows - Context

**Gathered:** 2026-10-19
**Status:** Ready for planning
**Mode:** `--auto`. Every gray area was resolved with the recommended option, and the alternatives are logged in 125-DISCUSSION-LOG.md. The operator has not reviewed these choices. D-09 (the `[Y/n]` → `[y/N]` flip) is a user-visible change and is called out for operator review.

<domain>
## Phase Boundary

This phase hardens capability-approval prompts and denial guidance, with Windows as the primary target. Unix gets the same rules where the upstream PRs touch Unix code.

- **APPR-01** (#1852, #1863): keystrokes queued before a consent prompt is armed cannot confirm it. Windows gets a console-mode analogue of the upstream termios guards.
- **APPR-02** (#2033): approval ids are unique under concurrency.
- **APPR-03** (#1254, #1527): neither the prompt nor the child's output is lost around an approval prompt. On Unix this is the PTY relay pause. On Windows the ConPTY I/O relay was removed in Plan 119-03, so the hazard is the shared console instead (D-14).
- **APPR-04** (#1677, #2047, #1992, #1816, #1941, #1541, and the `why` bundle #1554/#1556/#1638/#1751): denial guidance never proposes over-broad grants (`%USERPROFILE%`, home, drive roots), and denial rendering stays CLI-side per ADR-86 D-02.

Success criteria (ROADMAP):
1. Keystrokes queued before a prompt is armed cannot confirm it (Windows console-mode guard).
2. Approval ids are unique under concurrency.
3. Grant suggestions never propose `%USERPROFILE%`, home or drive roots.

Out of scope:
- A Windows denial footer or diagnostic renderer (D-19).
- The #1677 approval-backend registry and webhooks (D-22; FUT-12).
- The #2033 orphan-reaping slice and its lexical-why slice (D-11).
- The `20261017-windows-redaction-policy-gap` todo, which stays a separate follow-up.
</domain>

<decisions>
## Implementation Decisions

### Carried forward (already decided; do not re-ask)
- **D-01:** The Phase 122 D-04, 123 D-01 and 124 D-01 process rules apply unchanged:
  - Every new test is RED on the pre-change fork, and gets a perturbation proof (the mutation compiles, the test fails on an assertion, the revert restores green).
  - Perturbation runs are sequential. Nothing edits `crates/` while one is running.
  - Cfg-gated Unix code gets cross-target clippy on both targets: `cross` for linux-gnu, and `cargo-zigbuild` for darwin with `SDKROOT` unset. The only accepted errors are the 3 dead-code errors in `crates/nono-cli/tests/boundary_pointer_banner.rs`.
  - Every test selector must run at least one test. The real package names are `nono-sandbox`, `nono-sandbox-proxy` and `nono-sandbox-cli` (use `--bin nono`; there is no lib target).
  - The Windows `--bin nono` baseline is 9 known failures (see memory `nono_cli_windows_baseline_test_failures`). Anything beyond those is a regression.
  - `.planning/` text describes only the fork's behaviour.
  - Never run the `gsd-sdk` STATE/ROADMAP writers. Hand-edit them.
  - `make` is not installed on this host.
  - Python text-mode rewrites turn LF into CRLF here and break `include_str!` source scans, so write in binary mode.
- **D-02:** Fail secure. If a prompt guard cannot be armed (console mode cannot be read or set, the flush fails, or there is no console), the request is DENIED, never asked unguarded.
- **D-03:** The disposition vocabulary is ABSORB / ADAPTED / ALREADY PRESENT / ALREADY SAFE / SKIP / DEFER. Every row needs a symbol-level read, not file presence. An ALREADY SAFE row gets a characterization test, recorded as the explicit RED exception (122 D-23).
- **D-04:** Plan by CLASS, not by finding (P117 lesson). Every consent prompt and every grant-suggestion site gets the same rule, and a test asserts that the rule is the same across the mirror sites.
- **D-05:** Phase 123 D-07 (audit before act) stays in force for every approval path this phase touches.

### APPR-01: type-ahead guard on consent prompts (#1863 ADAPTED, #1852 SKIP)
- **D-06:** Add one fork-owned prompt helper (a `terminal_prompt` module, modelled on upstream's `read_consent_line`) and route EVERY consent-granting prompt through it:
  - `TerminalApproval` (`terminal_approval.rs:59-83`);
  - the CWD-share prompt (`output.rs:~1477`);
  - `rollback_ui.rs:~39`;
  - `learn_runtime.rs:~63`;
  - `profile_save_runtime::confirm` (Unix).

  A source-scan or structural test asserts that no consent prompt reads stdin, `/dev/tty` or CONIN$ outside the helper (D-04).
- **D-07:** **Windows guard sequence:**
  1. Open `\\.\CONIN$` with `GENERIC_READ | GENERIC_WRITE`. `FlushConsoleInputBuffer` needs write access. The researcher confirms whether a read-only handle fails.
  2. `GetConsoleMode`, then `SetConsoleMode` to force `ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT`, with an RAII guard that restores the saved mode on Drop on every exit path.
  3. Write the prompt.
  4. Wait the arming delay. Use upstream's `CONSENT_INPUT_DELAY` value (1s); the researcher confirms it.
  5. `FlushConsoleInputBuffer`, then read the line.

  Any failure in steps 1, 2 or 5 denies (D-02). Unsafe FFI stays wrapped in a safe API with `// SAFETY:` comments.
- **D-08:** **Unix guard:** port upstream's `TermiosRestoreGuard` plus a delay followed by `tcflush(TCIFLUSH)`. Reuse the existing `PromptTerminalGuard` (`profile_save_runtime.rs:~524`) if it fits, so there is one Unix guard, not two.
- **D-09:** **Consent is explicit `y`/`yes` only, on every prompt.** Any `[Y/n]` default-yes prompt that writes grants or paths into a profile flips to `[y/N]`. These are `profile_save_runtime::confirm(.., default_yes=true)` at `:~110` and `learn_runtime.rs:~207-225`. This matches upstream's consent principle. **It is a UX change; flag it for operator review in the phase summary.**
- **D-10:** The console logic sits behind a trait seam, so unit tests can drive it with a fake console that records mode, flush and read order. CI and `cargo test` have no console. A live type-ahead check on a real Windows console, and a live Unix check, go in 125-HUMAN-UAT.md.
- **#1852** (the denied-path selector) is **SKIP**: the fork has no selector (`render_denial_selector`, `RawTtyGuard` and `Key::` all have 0 hits).

### APPR-02: approval-id uniqueness (#2033)
- **D-11:** **#2033 id slice: ALREADY SAFE.** The fork's proxy endpoint approval fails closed and mints no id. Its orphan-reaping and lexical-why slices are SKIP (lexical-why is absent; reaping is outside APPR).
- **D-12a:** Add concurrency tests asserting that ids are unique across N threads × M calls for:
  - `nono::supervisor::aipc_sdk::generate_request_id` (`aipc_sdk.rs:~330`, 128-bit getrandom);
  - `exec_strategy::unique_request_id` (`exec_strategy.rs:~4383`, nanos + `AtomicU64`). This one is Unix cfg, so it runs under `cross test`.
- **D-12b:** Cap the Windows supervisor's `seen_request_ids` (`exec_strategy_windows/supervisor.rs:~599, ~1960, ~2071`) at the Unix limit `MAX_TRACKED_REQUEST_IDS = 4096` (`exec_strategy.rs:~173`, enforced at `~3824`). Overflow behaviour mirrors Unix exactly. Replay protection must never weaken: if the cap is reached, new requests are denied, never accepted unchecked. Add a test asserting that both platforms share one cap constant (D-04).
- **D-12c:** Replace `open_url_runtime.rs:~31` `format!("url-{}", pid)` with a random id from the same generator as D-12a.

### APPR-03: output and input around the prompt (#1254, #1527)
- **D-13:** **Unix: ABSORB #1254 and #1527 together.** These bring `request_approval_with_relay_paused`, `resume_terminal_after_prompt`, the `relay_ready_master_output_once` drain before and after the prompt, and the seccomp and socket-path prompt sites. This fixes the dangling `resume_terminal_after_prompt` doc link next to `pause_terminal_for_prompt` (`pty_proxy.rs:~812`). The code is cfg-gated, so both cross-target clippy gates are required.
- **D-14:** **Windows: ADAPTED.** `pty_proxy_windows.rs` has no relay to pause (Plan 119-03 removed the ConPTY I/O relay). The Windows analogue is:
  - (a) **Output:** the prompt's stderr writes and the supervisor's child-output echo (`start_logging` thread, `supervisor.rs:~796-851`) share one lock, so prompt text and child output are neither interleaved mid-line nor dropped. Child output produced during the prompt is buffered and flushed after it.
  - (b) **Input:** the foreground stdin pump (`supervisor.rs:~1085-1107`, the BrokerLaunchNoPty arm) is gated by a "prompt active" flag, so it does not consume console input while a prompt reads.
  - (c) **Shared-console arms** (BrokerLaunch and direct): the sandboxed child reads the same console directly, so the supervisor cannot stop it reading during the prompt. The D-07 flush removes queued type-ahead, which is the success criterion. Keystrokes typed during the prompt may still reach the child. This is recorded as a documented residual with a HUMAN-UAT live check. There is NO deny-on-shared-console mode.
- **D-15:** The researcher establishes whether two approval prompts can be live at the same time on Windows, through AIPC and file-path requests on separate pipe threads. If they can, prompts are serialized behind one mutex so their console reads never interleave. This is unverified today.

### APPR-04: denial guidance never over-broad
- **D-16:** **One guard, at the shared site.** `query_ext::suggested_flag_parts` (`query_ext.rs:~717-744`) gains an `is_sensitive_root` check (#1541 ADAPTED). It drives `nono why` on Windows, the Unix formatter (`formatter.rs:~1926`) and profile-save (`profile_save_runtime.rs:~750`). When the parent of a missing target is sensitive, the suggestion is the exact path with the `-file` flag variant, never the parent.
  - The sensitive set on **Windows**:
    - any drive root or UNC share root;
    - `%USERPROFILE%` and its parent (`C:\Users`);
    - `%APPDATA%` and `%LOCALAPPDATA%`.
  - On **Unix**: `/`, `$HOME`, and the XDG base roots.
  - On both: any protected root from `protected_paths::overlapping_protected_root` (#1941 ADAPTED).

  Comparison canonicalizes, strips the `\\?\` verbatim prefix, and compares by components. Never a string prefix.
- **D-17:** **Environment variables are untrusted.** Home and the profile roots come from the fork's existing validated-home and known-folder helpers (`config` module), not raw `%USERPROFILE%`/`$HOME`. If they cannot be resolved, the guard falls back to refusing parent widening for every missing target, which fails closed toward the exact path.
- **D-18:** **Every suggestion site obeys the same rule (D-04).** A test enumerates the sites and asserts that each one routes through the guard: `suggested_flag_parts`, the formatter grant help, profile-save, and the `--allow-domain` suggestions at `query_ext.rs:~267, ~349, ~397`. The library's `GrantPath` remediation already uses the exact denial path. Record it as ALREADY SAFE with a characterization test.
- **D-19:** **ADR-86 D-02 holds.** Rendering stays CLI-side. No rendering moves into the core library, and no Windows footer is built this phase (#1992 and #1816 Windows rendering: DEFER). Any new Windows guidance text that has a `NonoError` in hand consumes `diagnostic_code()`/`remediation()` rather than re-deriving remediation. The disposition table records that the "bridge" clause is met this way.
- **D-20:** **Shell-safe hostnames.** Absorb #1992's `is_shell_safe_hostname` and apply it to every `--allow-domain` suggestion (D-18 sites). A hostname that is not shell-safe produces no copy-paste suggestion. The #1992 proxy `snapshot_audit_events` / footer rendering is DEFER (Unix footer only; no Windows footer exists).
- **D-21:** Per-PR dispositions:
  - **#1816:** ABSORB in the Unix formatter (`#[cfg(not(windows))]`).
  - **#1554:** ABSORB. `why_runtime::resolve_allowed_domains` (`why_runtime.rs:~29-46`) propagates errors and no longer swallows them (a fail-open diagnostic today).
  - **#1556:** ABSORB the `deny_paths` / `from_caps_with_denies` / `matching_deny_path` data model. Windows deny matching keeps current fork semantics; WPATH-03 refinements belong to Phase 126 and are noted there.
  - **#1638:** ABSORB the core `scan_covering` / `CoveringCapabilities` query primitive (policy-free). Check `bindings/c` for exhaustive-match breaks, and run `--workspace --all-targets`.
  - **#1751:** ADAPTED, remainder only. Fix the AllowAll arm ignoring deny (`query_ext.rs:~402`) and add `why --allow-domain/--deny-domain`. The rest arrived in fork commit e6447678.
  - **#2047:** ADAPTED, Linux slice only. Rate limiting stops gating policy decisions (`supervisor_linux.rs:~1119`), so allowed calls are never denied under load. Denial-audit throttling stays. The new CLI/profile config surface is DEFER.
- **D-22:** **#1677: DEFER to FUT-12.** Its `approval_runtime.rs` / `command_policy.rs` substrate is absent in the fork (ADR-116 Pole B); the fork hard-wires `Arc<TerminalApproval>` (`supervised_runtime.rs:~419, ~496`).

### Research follow-ups (auto-resolved after 125-RESEARCH.md)
- **D-23 (amends D-08):** `PromptTerminalGuard` swallows every error and has no delay. That fails open against D-02, so it is NOT reused. Replace it with a port of upstream's `TermiosRestoreGuard` (delay, then `tcflush`; errors propagate and deny). There is one Unix guard.
- **D-24 (amends D-09, O1):** Flip to `[y/N]`, and also delete the `default_yes` parameter so a default-yes consent prompt cannot be expressed. A source-scan bans the `[Y/n]` literal in production code. Still flagged for operator review.
- **D-25 (amends D-21 #1638, O2):** Absorb the core `scan_covering` / `CoveringCapabilities` primitive and the CLI union arm. Gate the union arm `cfg(not(windows))`, because `WindowsFilesystemPolicy::covers_path` (`nono/src/sandbox/mod.rs:~540`) needs a single rule with the requested mode and does not union Read and Write. A Windows union would make `nono why` report ALLOWED where the engine refuses, which is a fail-open diagnostic. Windows keeps single-cap sufficiency, which over-denies safely. Record this as a WPATH carry-forward for Phase 126. **Operator APPROVED 2026-10-19.**
- **D-26 (O3):** `suggested_flag_for_existing_target` (Unix formatter "upgrade the existing grant") obeys the D-16 class rule. When the target is a sensitive root, it prints a "narrow the existing broad grant" message instead of a flag. **Operator APPROVED 2026-10-19.**
- **D-27 (O4, new site):** The core-lib hints at `nono/src/sandbox/windows.rs:~2619, ~2639` emit `--allow {parent of exe/interpreter}`. That is a read-write grant on a parent directory, which can be a drive root. They join the D-18 class. The fix:
  - add a policy-free structural `is_filesystem_root` check (a drive or UNC root carries no policy content, so the library stays policy-free);
  - suggest `--read-file <exe>` when the parent is a root;
  - otherwise change `--allow` to `--read`, which is least privilege; coverage checks only Read.

  Update the existing test at `windows.rs:~4685`. Record the core error-string change in the summary.
- **D-28 (O5):** The #1527 `prepare_parent_output_area` slice is DEFER, because it depends on the unabsorbed upstream f782ddcd. The other #1527 changes are ADAPTED onto the fork's `proxy_master_to_client()`. The residual (possible stale partial-line artifacts after a Unix prompt) gets a HUMAN-UAT visual check.
- **D-29 (O6):** The Windows `seen_request_ids` insert keeps Unix ordering (insert, then token check) for parity, under the shared `check_and_record` helper and cap (D-12b). The capability pipe's DACL already limits peers. The ordering is documented.
- **D-30 (amends D-12b/D-12c):** Add an always-compiled `request_ids` module that holds `MAX_TRACKED_REQUEST_IDS` and a shared `check_and_record`, used by both the Unix and Windows dispatchers. `exec_strategy` is a cfg-aliased module, so the Unix constant cannot be reached from the Windows module. `generate_request_id` becomes a public, cross-platform function in the core library (a policy-free primitive) and serves D-12a and D-12c. D-12c is hygiene, not a security fix: Unix OpenUrl never consults the replay set.
- **D-31 (amends D-14b):** The Windows stdin pump is parked in a blocking read, so a flag checked after the read cannot stop it eating the operator's answer. Use the research's polling pump with a "parked" handshake: the prompt waits until the pump confirms it is parked before it flushes and reads. If the handshake times out, the request is denied (D-02).
- **D-32 (amends D-15):** Research confirmed that one capability-pipe thread serves AIPC and file requests serially, so two prompts are not live at once today. A process-wide prompt lock is still added, so a future second server thread cannot interleave prompts.
- **D-33 (amends D-16):** Port the #1941 protected-root primitive cross-platform rather than calling `overlapping_protected_root`, which is `cfg(not(windows))`. Normalize verbatim prefixes on both sides. AppData roots come from `dirs` (which uses `SHGetKnownFolderPath`) plus `validated_home()`. Environment-derived roots can only ADD to the sensitive set, never remove from it. The guard is a pure function over injected roots, so its tests do not depend on the 9 baseline-failing config tests.
- **D-34:** Apply the D-20 shell-safe rule to the path part of the `--allow-domain https://host{path}` suggestion at `query_ext.rs:~349` as well. If it is not shell-safe, emit no suggestion.
- **D-35 (corrects D-11):** The #2033 orphan-reaping slice is ALREADY PRESENT (`owned_children` exists in the fork), not SKIP.
- **D-36:** Delete the dead Windows `promote_confirm` branch in `profile_cmd.rs`, which is `cfg(not(windows))` as a whole.

- **D-37 (plan-check follow-up):** This phase does not widen WHEN consent prompts appear. Prompts that are gated on `stdin().is_terminal()` today (the CWD-share prompt in `output.rs`, `rollback_ui::review_and_restore`) keep that gate and AND it with the new `consent_prompt_available()`. A run with piped stdin keeps skipping the prompt, as it does now ("Skipping CWD prompt (non-interactive)..."). This avoids unattended runs hanging on a prompt nobody can see.
- **D-38 (plan-check follow-up, refines D-07):** The arming order is: arm, then the "waiting" notice, delay, flush, the full prompt text, read, restore. Nothing can be typed against a prompt the user cannot see yet. The FULL prompt text, including the multi-line approval header that names the capability, goes out through the helper inside the `PromptSession` (lock + output gate). It is never written by `eprint!` before the session exists.

### Claude's Discretion
- Wave layout, the helper module name and location, the disposition doc filename (suggested: `125-APPR-DISPOSITIONS.md`), and how the D-14a buffering is bounded. The buffer must be bounded, and must not block the child indefinitely.

### Reviewed Todos (not folded)
- `20261017-windows-redaction-policy-gap` (score 0.6, matched only on the keyword "windows"): this is session-metadata redaction, not approvals or prompts. The operator scheduled it as a separate follow-up in Phase 123.
- `20260611-msi-vcredist-prereq` and `20260816-ci-gates-outlived-their-scope` (score 0.4, matched on the generic words "phase" and "confirm"): unrelated.
</decisions>

<canonical_refs>
## Canonical References

**Downstream agents MUST read these before planning or implementing.**

### Scope and requirements
- `.planning/REQUIREMENTS.md`: APPR-01..04 (~260-263), FUT-12 (~280), UPSEC-03 (~231).
- `.planning/ROADMAP.md`: the Phase 125 block, with its goal and 3 success criteria.
- `.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md`: rows for the APPR PRs.
- `.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/inputs/upstream-commits.txt`.
- `.planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-UPST13-DISPOSITION.md`: the #1254 → APPR-03 row.
- Upstream commits (available locally on `upstream/main`):
  - c99f97be (#1852); 4e3dab5f / 2f3d3440 / 99d08cb2 (#1863)
  - 7a98f3e8 (#2033)
  - 46db3ffb (#1254), 1baf56af (#1527)
  - 172d3358 (#1541), dbb601f3 (#1941), 00b4086f (#1816), 1678d8fc (#1992), 01f7feea (#2047), 5c0886d2 (#1677)
  - cdf02fc9 (#1554), 663ee004 (#1556), 26c27d7f (#1638), daf8dd94 (#1751)

### Prior-phase rules and design records
- `.planning/phases/124-unix-tier-security-parity/124-CONTEXT.md`: D-01 process rules.
- `.planning/phases/123-pack-profile-snapshot-and-audit-integrity/123-CONTEXT.md`: D-07 audit before act.
- `.planning/phases/122-network-filter-credential-route-hardening/122-NETH05-DISPOSITIONS.md`: the disposition table format.
- `.planning/phases/124-unix-tier-security-parity/124-PERTURBATION-EVIDENCE.md`: the perturbation evidence format.
- `proj/ADR-86-library-boundary-convergence.md`: the D-02 Windows rendering carve-out.
- `.planning/phases/119-security-model-boundary-statement/119-03-SUMMARY.md`: the ConPTY relay removal and the console input "theft" notes.
- `.planning/phases/116-tool-sandbox-divergence-audit-disposition-adr/116-DIVERGENCE-LEDGER.md`: Pole B (why #1677's substrate is absent).

### Project rules
- `CLAUDE.md`: Fail Secure, Path Security (component comparison, untrusted environment variables), unsafe only for FFI with `// SAFETY:`, and the cross-target clippy MUST.
- `.planning/templates/cross-target-verify-checklist.md`.
</canonical_refs>

<code_context>
## Existing Code Insights

### Reusable Assets
- `crates/nono-cli/src/terminal_approval.rs:59-83`: the `/dev/tty` and `CONIN$` open and the explicit `y`/`yes` check.
- `crates/nono-cli/src/profile_save_runtime.rs`: `PromptTerminalGuard` (~524, `tcflush` with no delay), `prompt_read_line` (~474), `confirm` (~110). The module is `#[cfg(not(windows))]` (`main.rs:88`).
- `crates/nono-cli/src/pty_proxy.rs:~812`: `pause_terminal_for_prompt`, used only by `startup_prompt.rs:47`.
- `crates/nono/src/supervisor/aipc_sdk.rs:~330`: `generate_request_id` (getrandom).
- `crates/nono-cli/src/exec_strategy.rs`: `unique_request_id` (~4383), `MAX_TRACKED_REQUEST_IDS` (~173, enforced at ~3824).
- `crates/nono-cli/src/exec_strategy_windows/supervisor.rs`: `seen_request_ids` (~599, ~1960, duplicate rejection at ~2071), the `start_logging` echo (~796-851), the stdin pump (~1085-1107), the pipe-server thread (~498).
- `crates/nono-cli/src/query_ext.rs`: `suggested_flag_parts` (~717-744, guards only `/`), the domain suggestions (~267, ~349, ~397), the AllowAll arm (~402).
- `crates/nono-cli/src/protected_paths.rs:~112`: `overlapping_protected_root`.
- `crates/nono-cli/src/why_runtime.rs`: `resolve_denied_domains` (~19), `resolve_allowed_domains` (~29-46).
- `crates/nono-cli/src/sandbox_state.rs:~46`: `denied_domains`.
- `crates/nono-cli/src/supervisor_linux.rs:~1119`: the network rate limit before policy.

### Established Patterns
- Fork-owned copies of upstream modules carry a reconciliation note at the top (the `dynamic_tokens.rs:1-16` model).
- Windows FFI goes through `windows-sys` 0.59 with safe wrappers.
- The Windows approval path fails closed with "No console available" when CONIN$ cannot be opened. Keep that, and extend it to guard-arming failures.

### Integration Points
- `supervised_runtime.rs:~419, ~496`: where `TerminalApproval` is constructed.
- `audit_commands.rs:~118`: audit dedupe keeps the last record per id. A collision would merge rows silently, which is why D-12 matters.
</code_context>

<specifics>
## Specific Ideas
- Before this phase, `suggested_flag_parts` turns a missing `C:\x.txt` into `--write C:\`, a missing `%USERPROFILE%\newfile` into `--write C:\Users\<me>`, and a missing `C:\Users\x` into `--write C:\Users`. These three cases are the RED tests for success criterion 3.
- A queued `y\r\n` in a fake console's input buffer before the prompt is armed must yield Denied. That is the RED test for success criterion 1.
</specifics>

<deferred>
## Deferred Ideas
- #1677 approval backends and the registry (FUT-12, with #1879 webhooks).
- A Windows denial footer that renders #1992 network-denial guidance and #1816 grant help.
- The #2047 `NetworkDenialAuditConfig` CLI/profile surface.
- The #2033 orphan-reaping slice, if the fork's `owned_children.rs` lacks it. A future sync confirms.
- WPATH-03 deny-matching semantics on Windows for #1556 (Phase 126).
</deferred>

---

*Phase: 125-supervisor-approval-prompts-diagnostics-on-windows*
*Context gathered: 2026-10-19 (auto mode)*
