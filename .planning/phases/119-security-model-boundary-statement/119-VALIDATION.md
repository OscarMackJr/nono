---
phase: 119
slug: security-model-boundary-statement
status: draft
nyquist_compliant: false
wave_0_complete: false
created: 2026-09-07
---

# Phase 119 — Validation Strategy

> Per-phase validation contract for feedback sampling during execution.
> Derived from `119-RESEARCH.md` §Validation Architecture. Locked decisions live in `119-CONTEXT.md`.

---

## Test Infrastructure

| Property | Value |
|----------|-------|
| **Framework** | Rust built-in test runner (`cargo test`), workspace-standard — no separate framework config |
| **Config file** | none — Wave 0 adds test files, not infrastructure |
| **Quick run command** | `cargo test -p nono-sandbox-proxy --test payload_surface_scan` (D-15 discovery test) |
| **Full suite command** | `cargo test -p nono-sandbox-proxy && cargo test -p nono-sandbox-cli` |
| **Estimated runtime** | ~60-90 seconds for both crate suites; the D-15 test alone is < 5s (source scan, no I/O) |

> ⚠ **Crate-name house rule.** The package names are `nono-sandbox`, `nono-sandbox-cli`,
> `nono-sandbox-proxy` — **not** `nono` / `nono-cli` / `nono-proxy`. A wrong `-p` selector
> **exits 0 with 0 tests run**. Every verify step must assert *exits 0 **AND** runs ≥ 1 test*.
> `nono-cli` has no lib target, so `--lib` selectors against it match nothing.

---

## Sampling Rate

- **After every task commit:** `cargo test -p nono-sandbox-proxy --test payload_surface_scan` (BLOCKING for the D-15 task) or the task's own named test.
- **After every plan wave:** `cargo test -p nono-sandbox-proxy` and `cargo test -p nono-sandbox-cli`, each asserting a non-zero test count.
- **Before `/gsd:verify-work`:** both crate suites green; `cargo fmt --all -- --check` clean (clippy-green ≠ rustfmt-clean).
- **Phase gate:** `cargo test --workspace` compared **against the documented pre-existing baseline**, not against zero — CI currently stands at 16 green / 6 red with all reds characterised and pre-existing. Do not treat them as this phase's regressions.
- **Max feedback latency:** ~90 seconds.

---

## Per-Task Verification Map

> Task IDs are provisional — the planner assigns final numbering. The Requirement / Test Type /
> Command columns are the contract; the planner maps them onto real task IDs.

| Task ID | Plan | Wave | Requirement | Threat Ref | Secure Behavior | Test Type | Automated Command | File Exists | Status |
|---------|------|------|-------------|------------|-----------------|-----------|-------------------|-------------|--------|
| TBD | D-15 | 1 | BOUND-01 | T-119-02 | Payload-touching sites in `nono-proxy` stay confined to the documented declared-field set; a new body-touching site is detected | discovery scan + perturbation proof | `cargo test -p nono-sandbox-proxy --test payload_surface_scan` | ❌ W0 | ⬜ pending |
| TBD | D-08 | 1 | BOUND-03 (SC4) | T-119-01 | Supervisor's real `OpenProcess` access outcome from a contained child, recorded verbatim | one-shot live measurement (**not** a pass/fail gate) | manual probe run under `BrokerLaunchNoPty`; capture `GetLastError()` | ❌ W0 | ⬜ pending |
| TBD | D-04 | 2 | BOUND-01 | — | The boundary-doc pointer string is present in the run banner | unit or subprocess-capture assertion on exact text | `cargo test -p nono-sandbox-cli` (named test) | ❌ W0 | ⬜ pending |
| TBD | D-01/02/03/09 | 2 | BOUND-01, BOUND-02 | T-119-02 | Published page states the per-path payload claim + the ADR-65-cited filesystem limit | docs CI (`docs-checks` job) + `/gsd:code-review` | CI `docs-checks`; manual wording review vs D-09 | ✅ existing | ⬜ pending |
| TBD | BOUND-02 anchor | 2 | BOUND-02 | — | Minifilter absence classifies `NotApplicable`, never `Unconfirmed` | **no new test** — pre-existing anchor | `cargo test -p nono-sandbox-cli --test layer_registry_meta_test` | ✅ pre-existing | ⬜ pending |
| TBD | D-05/D-07 | 3 | BOUND-03 | — | Six rulings each carry verdict + reasoning + reversal trigger | prose only — D-14 excludes code pinning by design | manual review + `/gsd:code-review` on grounding-fact citations | N/A by design | ⬜ pending |
| TBD | D-10/D-11/D-12 | 1 | — (carried defect, not a BOUND req) | — | Root cause named, or provably unreachable from this host; blast radius established | manual diagnosis under evidence-based cutoff | N/A — diagnostic work; a regression test belongs to the fix if the branch lands there | N/A until root cause known | ⬜ pending |

*Status: ⬜ pending · ✅ green · ❌ red · ⚠️ flaky*

---

## Wave 0 Requirements

- [ ] `crates/nono-proxy/tests/payload_surface_scan.rs` — the D-15 class-based discovery test **plus its perturbation proof**. Reuse the idiom in `crates/nono-cli/tests/receipt_content_free_scan.rs`, which parses real source fresh every run and proves itself against an **in-memory synthetic source string** (no real-file edit/revert needed).
- [ ] A probe binary/example for D-08 — e.g. `crates/nono-cli/examples/ppl_supervisor_probe.rs`, following the existing `examples/spike_wfp_appcontainer.rs` precedent. **Not** a `cargo test`: it produces the measured outcome the ADR records.
- [ ] A test asserting the D-04 banner pointer's exact text — either `output.rs`'s own `#[cfg(test)]` module or a `nono-cli/tests/` subprocess-capture test.
- [ ] Framework install: **none required** — `cargo test` is fully set up for both crates.

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| Supervisor protection posture under a contained child | BOUND-03 / SC4 | D-08 records a **fact about today's system**, not a repeatable gate. The ADR records the outcome; making it a green/red test would change what is being asserted. | Run the probe under the `BrokerLaunchNoPty` arm (requires a profile with `windows_low_il_broker: true` **and** a session SID — see Host Constraints). Capture `GetLastError()` verbatim for each of `PROCESS_VM_WRITE`, `PROCESS_TERMINATE`, and thread-context access. Record the transcript. |
| `nono shell` interactive render — root cause + blast radius | carried defect (not a BOUND req) | Diagnosis, not verification. Cutoff is evidence-based per D-11; blast radius per D-12. | Repro from **PowerShell** (broker runs fail GLE=87 under git-bash/MSYS). `Remove-Item Env:PWD` first — git-bash's exported `PWD` leaks through and overrides `-WorkingDirectory`. |
| Six-technique rulings are grounded in what the fork actually has | BOUND-03 | A ruling is a decision; no runtime assertion can falsify it. D-14 excludes it from pinning deliberately. | `/gsd:code-review` checks each ruling's cited grounding facts against the tree. |
| Docs page wording matches D-09's per-path split | BOUND-01 | Wording precision, not behavior. | Confirm the page does **not** reproduce REQUIREMENTS.md's flatter BOUND-01 phrasing, which D-09 deliberately supersedes. |

---

## Host Constraints Affecting Validation

- **Session is NON-ELEVATED.** `icacls /setowner` is a no-op; elevated-ownership behaviour cannot be proven locally. Research assessed the D-08 Low-IL → Medium-IL `OpenProcess` probe as **not** requiring elevation (marked MEDIUM confidence, assumption A2) — if that proves wrong at execution time, say so and record the limit rather than silently deferring to CI. D-08 says do not defer this to CI.
- **`make` is not installed** — invoke `cargo` directly; `make ci` from CLAUDE.md is not runnable here.
- **`BrokerLaunchNoPty` reachability (closes research open question A4/#1):** `prefers_low_il_broker` sources from the profile field `windows_low_il_broker` (`crates/nono-cli/src/execution_runtime.rs:618-620`, fail-safe `is_some_and` → absent profile yields `false` → `WriteRestricted`). The arm requires `prefers_low_il_broker && has_session_sid` (`crates/nono-cli/src/exec_strategy_windows/launch.rs:1414`). Seven built-in profiles set `windows_low_il_broker: true` in `crates/nono-cli/data/policy.json`. **The plain `nono run` default is `WriteRestricted`, which stays Medium-IL on both sides — a DACL boundary, not a MIC one — and is the WRONG arm to probe.**
- **`windows_run_*` live tests are ~20s each**; a full `env_vars` sweep stalls. Always filter.
- **The 36-binary CLI integration sweep stalls at ~25 min** — do not invoke it as a gate.
- **Cross-target clippy** (`cross` linux-gnu + `cargo-zigbuild` apple-darwin, both `-D warnings -D clippy::unwrap_used`) is MUST for any cfg-gated Unix edit. Not anticipated for this phase — **confirm before closing**, since a Windows-host `cargo check` is structurally blind to those branches.

---

## Validation Sign-Off

- [ ] All tasks have `<automated>` verify or a Wave 0 dependency
- [ ] Sampling continuity: no 3 consecutive tasks without automated verify
- [ ] Wave 0 covers all ❌ MISSING references above
- [ ] No watch-mode flags
- [ ] Every verify step asserts *exits 0 AND runs ≥ 1 test* (wrong-`-p`-selector guard)
- [ ] Feedback latency < 90s
- [ ] `nyquist_compliant: true` set in frontmatter

**Approval:** pending
