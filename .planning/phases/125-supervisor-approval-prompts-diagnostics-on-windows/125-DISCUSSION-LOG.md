# Phase 125: Supervisor Approval, Prompts, Diagnostics on Windows - Discussion Log

> **Audit trail only.** Do not use this file as input to planning, research, or execution agents.
> The decisions are captured in CONTEXT.md. This log keeps the alternatives that were considered.

**Date:** 2026-10-19
**Phase:** 125-supervisor-approval-prompts-diagnostics-on-windows
**Mode:** `--auto`. Every gray area was auto-selected and resolved with the recommended option. The operator has not reviewed them.
**Areas discussed (all auto-selected):** the Windows console guard, prompt coverage, consent defaults, approval-id scope, Windows prompt input/output contention, concurrent prompts, the sensitive-root set, where the guard lives (ADR-86), the Unix relay PRs, and #2047/#1677.

---

| Area | Question | Options | Selected |
|---|---|---|---|
| Console guard | How is type-ahead defeated on Windows? | (a) CONIN$ read+write, save and force line/echo/processed mode with an RAII restore, delay, `FlushConsoleInputBuffer`, then read; deny on any failure (recommended); (b) flush only, without mode control; (c) `ReadConsoleInputW` with a raw key-event filter | (a) → D-07, D-02 |
| Prompt coverage | Which prompts get the guard? | (a) Every consent-granting prompt through one helper, with a source-scan test (recommended); (b) `TerminalApproval` only | (a) → D-06 |
| Consent default | What about `[Y/n]` default-yes prompts that write to profiles? | (a) Flip them to `[y/N]` (recommended, upstream consent principle, more restrictive); (b) keep the defaults | (a) → D-09, flagged for the operator |
| Test seam | How is console code tested without a console? | (a) A trait seam with a fake console, plus HUMAN-UAT live checks (recommended); (b) live-console tests only | (a) → D-10 |
| Approval ids | What is APPR-02's scope? | (a) #2033 ALREADY SAFE, plus concurrency tests, a Windows `seen_request_ids` cap of 4096 matching Unix, and a random open-url id (recommended); (b) characterization test only | (a) → D-11, D-12a-c |
| Windows I/O around the prompt | How are prompt and child I/O kept apart? | (a) A shared output lock with bounded buffering, a gated NoPty stdin pump, and the shared-console arm documented as a residual (recommended); (b) deny every prompt when the console is shared; (c) document only | (a) → D-14 |
| Concurrent prompts | Can two prompts be live at once? | (a) The researcher establishes it; if yes, serialize behind one mutex (recommended); (b) assume not | (a) → D-15 |
| Sensitive roots | Which roots must never be suggested? | (a) Windows: drive/UNC roots, `%USERPROFILE%` and its parent, `%APPDATA%`, `%LOCALAPPDATA%`. Unix: `/`, `$HOME`, XDG. Both: protected roots. Canonicalize and compare by component (recommended); (b) drive roots and home only | (a) → D-16 |
| Untrusted environment | Where do home and profile roots come from? | (a) The validated-home/known-folder helpers, and if unresolved, never widen to a parent (recommended); (b) raw environment variables | (a) → D-17 |
| Guard placement (ADR-86) | Where does the guard live, and is a Windows footer built? | (a) In the shared `suggested_flag_parts`, with every site routed through it and no Windows footer (recommended); (b) build a Windows footer now | (a) → D-16, D-18, D-19 |
| Unix relay PRs | Absorb #1254 and #1527 in a Windows-parity phase? | (a) ABSORB together, with both cross gates (recommended; APPR-03 cites them); (b) DEFER | (a) → D-13 |
| #1992 | How much of #1992? | (a) `is_shell_safe_hostname` on every domain suggestion, with the footer deferred (recommended); (b) all of it; (c) DEFER all | (a) → D-20 |
| #2047 | Absorb the Linux throttle change? | (a) The reorder only (rate limit no longer gates policy), with the config surface deferred (recommended); (b) the full PR; (c) DEFER | (a) → D-21 |
| #1677 | Absorb the approval backends? | (a) DEFER to FUT-12 (recommended; the substrate is absent under Pole B); (b) port the substrate | (a) → D-22 |
| Todos | Fold the matched todos (scores 0.6/0.4/0.4)? | (a) Review without folding, since the matches are keyword noise outside the APPR scope (recommended); (b) fold them as the auto rule (score ≥ 0.4) says | (a). This deliberately deviates from the auto-fold rule, on the scope guardrail. |

## Claude's Discretion
- Wave layout, the helper module name, the disposition doc filename, and the bound on output buffering.

## Deferred Ideas
- #1677 and the FUT-12 webhooks.
- A Windows denial footer (#1992, #1816).
- The #2047 config surface.
- The #2033 orphan-reaping slice.
- #1556 WPATH-03 semantics (Phase 126).

## Research follow-ups (auto-resolved after 125-RESEARCH.md)

| Question | Options | Selected |
|---|---|---|
| Reuse `PromptTerminalGuard`? | (a) Replace it with upstream's `TermiosRestoreGuard`, since the existing guard swallows errors and fails open (recommended); (b) reuse it | (a) → D-23 |
| Remove `default_yes` as well as flipping it? (O1) | (a) Delete the parameter and ban the `[Y/n]` literal (recommended, more restrictive); (b) flip only | (a) → D-24 |
| #1638 read/write union on Windows? (O2) | (a) Gate the union arm `cfg(not(windows))` (recommended; Windows enforcement does not union, so a union there would be a fail-open diagnostic); (b) a plain ABSORB | (a) → D-25 |
| Guard the existing-target "upgrade" echo? (O3) | (a) Guard it and print a narrowing message (recommended, class rule); (b) leave it | (a) → D-26 |
| Fix the core-lib `--allow {parent}` hints? (O4) | (a) Add a structural root check, `--read-file` at roots and `--read` otherwise (recommended); (b) leave them | (a) → D-27 |
| #1527 `prepare_parent_output_area`? (O5) | (a) DEFER, since its dependency is unabsorbed, and check visually in HUMAN-UAT (recommended); (b) absorb f782ddcd too | (a) → D-28 |
| Windows replay insert order? (O6) | (a) Unix parity, documented (recommended); (b) insert after the token check | (a) → D-29 |
| Shared replay cap location | (a) An always-compiled `request_ids` module, with `generate_request_id` public in core (recommended); (b) duplicate the constant | (a) → D-30 |
| Pausing the stdin pump | (a) A polling pump with a parked handshake, denying on timeout (recommended); (b) a flag checked after the read, which cannot work | (a) → D-31 |
| Prompt lock even though prompts are serial today? | (a) Yes, a process-wide lock (recommended); (b) no | (a) → D-32 |
| Protected-root primitive on Windows | (a) Port #1941 cross-platform, with roots injected and environment roots only adding (recommended); (b) un-gate `overlapping_protected_root` | (a) → D-33 |

## Plan-check follow-ups (auto-resolved, iteration 1)

| Question | Options | Selected |
|---|---|---|
| Should prompts gated on `stdin().is_terminal()` start prompting when stdin is piped but a console exists? | (a) No: keep the old gate AND the new one, so piped stdin still skips (recommended; no hang risk for unattended runs, no scope widening); (b) widen to `consent_prompt_available()` only | (a) → D-37 |
| Where is the approval header written on Windows? | (a) Through the helper, inside `PromptSession`, with the full prompt text, after arming (recommended; closes the interleave and spoofing gap); (b) `eprint!` before the session | (a) → D-38 |
