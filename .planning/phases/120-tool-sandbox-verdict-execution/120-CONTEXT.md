# Phase 120: Tool-Sandbox Verdict Execution - Context

**Gathered:** 2026-09-08
**Status:** Ready for planning
**Source:** ADR Ingest Express Path (`proj/ADR-116-tool-sandbox-disposition.md`)

> **How this file was produced — read before trusting it.** The express path's
> `adr-parser.cjs` was run first (status gate passed: `accepted`). Its output was
> **rejected as unusable**: on all three format modes (`auto`, `narrative`, `madr`, `nygard`)
> it returned byte-identical results — 29 "decisions" and 39 "consequences_positive" that are
> line-split prose fragments, not discrete records (e.g. a "decision" reading
> *"feasibility matrix's row-by-row tally computed in the section below"*). ADR-116 is a
> narrative ADR, and the parser has no semantic handling for that shape. Handing a planner
> fragmented half-sentences labelled "locked decisions" would actively mislead it, so the
> sections below were synthesized **by hand from the ADR's actual structure** — its `## Decision`,
> `## Phase 120 Scope (D-14/D-15)`, `## Consequences`, and `## Operator Ratification (D-11 gate)`
> sections. Every decision below is traceable to one of those. This is a deliberate deviation
> from the mechanical path, recorded rather than silently performed.

<domain>
## Phase Boundary

Phase 120 executes ADR-116's ratified verdict: **formalize fork-native (Pole B)**. Upstream's
`tool-sandbox/` subsystem is **not adopted**; the fork's existing PreToolUse-hook + `nono run` +
Low-IL-broker path becomes a **permanent, named scope boundary** in the ADR-111/ADR-113 shape.

This is the **"close the divergence by naming the boundary" shape**, NOT a build-out. Three of the
four deliverables are recording/ratification work over already-dispositioned material; exactly one
is a genuine build item.

**Requirement:** TSBX-03 (sole requirement for this phase).

</domain>

<decisions>
## Implementation Decisions

### The verdict (locked, ratified 2026-09-08)

- **Pole B — formalize fork-native.** Ratified by operator sign-off on 2026-09-08, clearing the
  D-11 gate. Do not re-litigate the verdict; this phase executes it.
- **Pole A was rejected as NOT WORTH BUILDING, not as infeasible.** Per D-07/D-08: 2 of 11
  capabilities are `structurally-blocked` on Windows (dynamic per-open file policy — what
  Landlock/Seatbelt do natively and DACLs + mandatory integrity labels cannot express, gated on
  ADR-65's standing No-go/Conditional-go verdict for *either* pole); the other **9 of 11 are
  buildable** (5 `implementable-on-fork-primitives`, 4 `implementable-but-new-work`). ADR-116's
  Decision section states this "rules out treating Pole A as infeasible." **No artifact this phase
  produces may claim Pole A was impossible.**
- Pole B won on three of D-09's seven criteria stating concrete, unsoftened advantage:
  **enforcement depth**, **fail-direction under layer failure**, and **ongoing divergence +
  maintenance cost**. The remaining criteria were symmetric or (engine-agnosticism) favored Pole A.

### The four deliverables (from ADR-116 `## Phase 120 Scope (D-14/D-15)`)

Banding rule, verbatim from the ADR:
- **S** = wraps/extends one existing fork primitive with no new OS surface
- **M** = a new fork primitive is needed but no new kernel/OS mechanism
- **L** = a new OS-mechanism integration is required
- Commit counts are explicitly **not** the sizing basis.

1. **(S)** Formalize PR #4's PreToolUse-hook + Low-IL-broker path as a permanent, named scope
   boundary in a standalone operator-facing artifact — a `116-DIVERGENCE-LEDGER.md` carry-forward
   note plus the ROADMAP/REQUIREMENTS amendment. **The amendment half is ALREADY DONE** (quick task
   `260908-k94`, commits `fe29cda6` + `c3059e53`); the ledger carry-forward note is what remains.
2. **(S)** Close every one of `116-DIVERGENCE-LEDGER.md`'s **38** dispositioned tool-sandbox rows
   against this verdict — each row's disposition becomes "will not absorb, see ADR-116" rather than
   an open question. A recording task over already-dispositioned rows; no new code.
3. **(S)** Apply the ROADMAP/REQUIREMENTS amendment once ratified — **ALREADY DONE** by quick task
   `260908-k94`. Verify rather than redo.
4. **(M)** Name and address the **engine-agnosticism gap**: decouple `nono run`'s confinement
   primitive from the PreToolUse hook's Claude-Code-specific contract via an engine-neutral entry
   point. **This is the ONE genuine build item.** The underlying primitive
   (`nono run --profile ... -- <engine.exe>`) is already proven engine-neutral (Spike 003), so this
   is an integration layer, not a new kernel/OS mechanism.

### Scope discipline

- The feasibility matrix's **9 non-`structurally-blocked` rows are explicitly NOT deliverables.**
  They describe capabilities a from-scratch `platform/windows.rs` (Pole A) would need. Under Pole B
  none of that build-out happens. Do not convert them into tasks.
- Follow the **ADR-111 / ADR-113 shape**: record a permanent boundary, not a build-out.

### FUT-09 correction (flagged by ADR-116 itself)

- **FUT-09's wording is conditioned on an *adopt* verdict** ("only exists as future work if TSBX-02
  returns *adopt* and TSBX-03 cannot fully land inside v3.7"). It therefore does **not** apply
  verbatim to this Pole-B outcome. If deliverable 4 overruns Phase 120's v3.7 slot, that overflow
  needs its **own** future-work naming, distinct from FUT-09's literal text. Do not silently reuse
  FUT-09's wording for a case it was not written to cover.

### Claude's Discretion

- Plan/wave decomposition and task granularity.
- The concrete shape of deliverable 4's engine-neutral entry point (the ADR fixes the *goal*, not
  the API).
- Whether deliverables 1-3 collapse into one recording plan or stay separate.

</decisions>

<scope_fence>
## Scope Fence

**IN scope:** the four deliverables above; closing the 38 ledger rows; the ledger carry-forward
note; the engine-agnostic entry point.

**OUT of scope — do not plan these:**
- Absorbing upstream's `tool-sandbox/` subsystem in whole or in part (that is Pole A, rejected).
- Building `platform/windows.rs` or any of the feasibility matrix's 9 buildable capabilities.
- Reopening ADR-65's minifilter verdict, or per-file read policy inside a single directory —
  `structurally-blocked` for **either** pole, not unlocked by this verdict.
- Reopening `116-DIVERGENCE-LEDGER.md`'s two named exceptions (the 12-commit Uncovered-Window
  Finding and the 3-item Post-Fence Residue Finding). They remain open, **operator-gated**
  proposals, explicitly unaffected by this verdict.
- Changing anything under `crates/nono/src/` — ADR-86's policy-free library boundary and the
  Windows security model (AppContainer, Low-IL, WFP, Job Object) are unaffected by either pole
  (D-18), and D-09 scored the ADR-86 criterion a wash.

</scope_fence>

<canonical_refs>
## Canonical References

**Downstream agents MUST read these before planning or implementing.**

### The verdict and its scope
- `proj/ADR-116-tool-sandbox-disposition.md` — the ratified decision. Read `## Decision`,
  `## Phase 120 Scope (D-14/D-15)`, `## Consequences`, `## D-12: Reversal Triggers + Re-Test Point`,
  and `## Operator Ratification (D-11 gate)`.
- `.planning/phases/116-tool-sandbox-divergence-audit-disposition-adr/116-DIVERGENCE-LEDGER.md` —
  the 38 dispositioned rows deliverable 2 must close, and the two named exceptions that stay open.
- `.planning/phases/116-tool-sandbox-divergence-audit-disposition-adr/116-FEASIBILITY-MATRIX.md` —
  the D-07 11-row matrix; source of the 2-blocked / 9-buildable split.

### The shape to imitate
- `proj/ADR-111-*.md` and `proj/ADR-113-*.md` — the "record a permanent boundary, not a build-out"
  precedent ADR-116 names twice. Match this shape.

### Fork invariants that must not move
- `proj/ADR-86-library-boundary-convergence.md` — policy-free library boundary.
- `.planning/architecture/adr-65-minifilter-go-no-go.md` — standing No-go/Conditional-go verdict;
  the reason per-file read policy is structurally unavailable. **Locked at this path by D-46-A2 —
  do not relocate it.**

### Deliverable 4 (the build item)
- `crates/nono-cli/data/hooks/nono-tool-hook.ps1` — the shipped 57-line PreToolUse wrapper
  (fail-closed deny JSON on any non-zero exit) whose Claude-Code-specific contract must be decoupled.
- `.planning/quick/260528-sch-spec-the-sandbox-the-tools-windows-tool-/260528-sch-SPEC.md` — the
  "sandbox the tools, not the TUI" design.
- Project skill `spike-findings-nono` (SEED-004) — engine-agnostic confinement patterns, proven
  constraints, and landmines. Directly relevant to the multi-engine surface.

</canonical_refs>

<specifics>
## Specific Ideas

- Deliverables 1 (partly) and 3 are **already complete** via quick task `260908-k94`
  (`fe29cda6`, `c3059e53`). Phase 120 should **verify** them, not redo them. Planning them as fresh
  work would produce duplicate edits to ROADMAP/REQUIREMENTS.
- The 38 ledger rows split as 7 pre-fence + 20 fenced + 11 post-fence, and **windows-touch is 0 of
  38** — no commit in the subsystem's entire history touches Windows.
- Success criterion shape: a future reader encountering upstream's `tool-sandbox/` must find a
  **recorded decision** explaining its absence, not silence.

</specifics>

<success_criteria>
## Success Criteria (from ADR-116 Consequences)

1. **Ledger closure confirmed, not reopened** — the two named exceptions stay open and
   operator-gated; this phase does not alter that closure.
2. **The boundary is permanent, not a placeholder** — a future sync touching `tool-sandbox/` must
   re-affirm the decision **by citing ADR-116**, the same obligation ADR-111 places on future
   `resource`-module syncs, rather than treating non-adoption as an unabsorbed gap to close.
3. **Future syncs check the D-12 trigger list**, not a reasoning paragraph — starting with
   UPST13/FUT-08.
4. **Fork invariants unaffected (D-18)** — Windows security model and ADR-86 boundary unchanged.

</success_criteria>

<risk_summary>
## Risk Summary

ADR-116's parsed `consequences_negative` was empty, but two real risks are stated in its prose and
must not be lost:

- **The engine-agnosticism gap is Pole B's named weak spot.** D-09 records it as the one criterion
  stating a concrete Pole-A advantage — "an undone integration problem in the PreToolUse hook
  contract rather than in the confinement primitive itself." It stays open regardless of the
  verdict, and deliverable 4 is the only item that addresses it. It is also the item most likely to
  overrun the v3.7 slot (see the FUT-09 correction).
- **A Phase 117 wording conflict is named but unresolved (Consequences item 6).** Phase 117's SC2
  requires a layer failure to produce "either an **abort** or a visibly **downgraded** claim." The
  fork's `WindowsTokenArm` cascade does a third thing: it **switches to a different
  token-construction mechanism that preserves the same confinement class**. Whether that counts as
  a legitimate third outcome is **not resolved** — Phase 117 owns that contract. ADR-116 names this
  explicitly rather than silently reconciling it; Phase 120 must do the same.

</risk_summary>

<deferred>
## Deferred Ideas

- The engine-agnosticism decoupling, **if** it cannot land inside Phase 120's v3.7 slot — needs its
  own future-work name (NOT FUT-09, which is adopt-conditioned).
- The two `116-DIVERGENCE-LEDGER.md` named exceptions (12-commit Uncovered-Window Finding, 3-item
  Post-Fence Residue Finding) — open operator-gated proposals, out of scope here.
- Any Pole-A capability build-out — permanently out of scope under this verdict, reopenable only
  via D-12's reversal triggers.

</deferred>

---

*Phase: 120-tool-sandbox-verdict-execution*
*Context gathered: 2026-09-08 via ADR Ingest Express Path (parser output rejected; hand-synthesized — see note at top)*
