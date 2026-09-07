# Phase 119: Security-Model Boundary Statement + State-of-the-Art Decision Log - Context

**Gathered:** 2026-09-07
**Status:** Ready for planning

<domain>
## Phase Boundary

This phase produces **written artifacts that state limits**, plus the minimum code needed to make
those limits reachable and non-drifting:

1. **BOUND-01** — a statement of what nono governs (destination, credential, containment) and what
   it does not (payload contents), naming explicitly that a prompt exfiltrating a secret to an
   **allowlisted** host is invisible to host-level filtering.
2. **BOUND-02** — the filesystem guarantee restated in terms of the shipped mechanism, with per-file
   read policy inside one directory (`src/` readable, `.env` not) explicitly named as **not
   enforced**, citing ADR-65's standing No-go/Conditional-go verdict.
3. **BOUND-03** — each of the six §4 state-of-the-art Windows techniques ruled in or out **in
   writing**, with reasoning. The output is a set of decisions, not a set of omissions.

Plus a **carried defect** flagged from the Phase 118 close-out (NOT a BOUND requirement): `nono
shell`'s interactive rendering. The ROADMAP forbids letting it lapse in a docs-only phase — it is
either fixed here or converted into a recorded limit.

**This phase is NOT:** building payload inspection or TLS interception (FUT-10, its own milestone);
building a minifilter or per-file read policy (ADR-65 stands, explicitly out of scope); a
cross-platform restructure of the existing security-model docs (deferred, see `<deferred>`); an
upstream sync (FUT-08).

**Phase 119 IS a code phase, not docs-only.** Three decisions below (D-04, D-11, D-14) each land
production or test code, so the milestone invariant applies: **`/gsd:code-review` runs before
close-out** — executor self-check is not security evidence.

</domain>

<decisions>
## Implementation Decisions

### Artifact placement & audience

- **D-01 (LOCKED): A new dedicated published page is the canonical home.**
  `docs/cli/internals/security-boundary.mdx` covers BOUND-01 and BOUND-02 together, linked from both
  existing security-model docs. Rationale: BOUND-01's requirement text makes placement a security
  decision, not a filing decision — the limit must be *"discoverable without reading the proxy
  source"* so that *"no downstream consumer can over-claim content control."* One URL can be handed
  to a downstream consumer. `internals/` is deliberate: it is a normally-tracked directory, unlike
  `docs/cli/development/`, which is **gitignored-but-tracked** (editing files there requires
  `git add -f`; a plain `git add` exits 1 and breaks `&& git commit` chains).

- **D-02 (LOCKED): ADR-65 does not move; the new page quotes its verdict inline.**
  The page states ADR-65's literal §6 verdict text (**"No-go / Conditional-go"**) and its reasoning
  inline, then cites `.planning/architecture/adr-65-minifilter-go-no-go.md` as provenance.
  **Do not relocate ADR-65 into `proj/`.** Its location is already locked by a ratified decision:
  `adr-65-minifilter-go-no-go.md:149-153` records the `.planning/architecture/` path per **D-46-A2**,
  written down explicitly "so the close gate does not flag a wrong-path miss." Moving it would put
  two ratified decisions in conflict — the failure class this project has already hit (Cross.toml
  provisioning the very libdbus that ci.yml asserted must be absent). Quote the **literal verdict
  text, not a paraphrase** — Phase 116 set that precedent for this exact ADR.

- **D-03 (LOCKED): Cross-link both existing docs, and add a Unix-scope disclaimer.**
  `docs/cli/internals/security-model.mdx` (419 lines) and
  `docs/cli/development/windows-security-model.mdx` (220 lines) both gain a pointer to the new page.
  Additionally, `internals/security-model.mdx` gains **one sentence** stating that it describes the
  Unix backends and pointing to the Windows model. Rationale: that page is the canonical published
  security page and documents **only** Landlock/Seatbelt — its Summary makes unqualified,
  platform-neutral claims with zero Windows content, which is itself a latent over-claim on the one
  surface this phase exists to make honest. A full cross-platform reconcile is explicitly deferred.

- **D-04 (LOCKED): One durable pointer from the product to the boundary doc.**
  The docs page is canonical, and a single pointer from the running product names it — e.g. a line in
  `nono receipt verify` output or the run banner. Rationale: this directly answers RCPT-02's
  **accepted, un-closed limitation** — a clean tail-record deletion is undetectable by the keyless
  chain, `nono receipt verify` does not disclose that to an operator, and the limit *"currently lives
  only in planning docs."* An operator who never opens the docs site should still be able to find
  what nono does not claim. **This is what makes 119 a code phase.**
  Scope discipline: **one** pointer. Surfacing every limit at its own point of use is deferred.

### Decision-log shape

- **D-05 (LOCKED): One `proj/ADR-119-windows-technique-decision-log.md`, plus a summary table on the
  published page.** Six rulings with reasoning live in the ADR (the ADR-116 shape); the page carries
  a compact summary table linking to it. Reasoning lives where ADRs live; the reader-facing page
  stays short.

- **D-06 (LOCKED — corrects a stale rule): New ADRs go in `proj/`, not `.planning/architecture/`.**
  D-46-A2's "`.planning/architecture/` is the v2.6+ ADR location" **has been superseded in practice**
  — ADR-74, 86, 87, 98, 100, 108, 111, 112, 113, 114 and 116 all live in `proj/`. ADR-119 goes in
  `proj/`. ADR-65 staying in `.planning/architecture/` is a per-file note (D-02), not a rule this
  phase should follow. Planner: do not "fix" ADR-65's path to match D-06, and do not put ADR-119 in
  `.planning/architecture/` to match D-46-A2.

- **D-07 (LOCKED): Each ruling = verdict + reasoning + reversal trigger.**
  Every one of the six techniques gets a ruled-in/ruled-out verdict, the reasoning, and a **named
  condition that would reopen it** — the ADR-116 shape, which carries 5 reversal triggers. Rationale:
  the reversal trigger is what stops a "no" from silently becoming permanent, and is what lets the log
  answer "why didn't we consider X" years later. §4's own framing — *"a written 'considered,
  deferred, because —' for each"* — is the floor, not the bar.
  The six techniques, verbatim from `.planning/NONO_WINDOWS_DESIGN_REVIEW_FUTURE_PHASE_v0.1.md` §4:
  Windows Sandbox / Windows Server Containers (HCS); Restricted User Mode / Protected Process Light
  (PPL); WFP ALE layers beyond connect-time; ETW as an enforcement-adjacent escape-attempt signal;
  AppContainer capability profiles as positive grants; WDAC for exec gating.

- **D-08 (LOCKED): The PPL ruling records a MEASURED supervisor posture, not a reasoned one.**
  ROADMAP SC4 requires the supervisor's **own** protection posture, since a contained process that
  can tamper with its supervisor is a containment escape. Probe from a contained child whether the
  supervisor process can be opened for `PROCESS_VM_WRITE` / `PROCESS_TERMINATE` / `SetThreadContext`,
  and record **what actually came back**. This is the only one of the six §4 items that is a fact
  about today's system rather than a forward-looking choice. Asserting it from the mandatory-integrity
  model (NO_WRITE_UP implies a Low-IL child cannot open a Medium-IL supervisor for write) is exactly
  the honesty gap CINT-02 exists to prevent — the fork has already shipped one instance of "reports
  enforcing while a layer is silently inert."
  **Host note:** this dev session is **non-elevated**, but a Low-IL → Medium-IL open-process probe
  does not require elevation, so this IS locally measurable. Do not defer it to CI.

- **D-09 (LOCKED): The payload claim is stated PER PATH, not flat.**
  BOUND-01's premise ("the fork tunnels TLS transparently") is true of the CONNECT path and **not
  uniformly true**. The statement must read:
  - **CONNECT / tunneled routes** — payload-blind by construction.
  - **Reverse-proxy routes** — nono terminates TLS and **reads and rewrites specific declared
    fields**: credential injection (`Authorization: Bearer …`) and Phase 114 capture resolution via
    `resolve_capture_request_body()` in `handle_reverse_proxy`'s real request-body path. nono
    inspects and polices **no content**.

  Rationale: a flat "nono never sees payload" is falsifiable by anyone reading the proxy source —
  on the one page whose entire purpose is being trustworthy about limits. Accurate in both
  directions: do not over-claim control, do not under-claim capability.

### The carried `nono shell` defect

- **D-10 (LOCKED): Time-boxed root cause first, then branch on the finding.**
  Diagnose to root cause, then:
  - **in-process failure we control** (handle inheritance, pseudoconsole sizing, a missing pump) →
    **fix it**;
  - **OS refusal** (the `0xC0000142`-class structural wall that previously blocked the interactive
    TUI and drove the pivot to sandbox-the-tools) → **record it as a named limit under BOUND-01** on
    the new page, with the evidence link.

  The branch rule is written here so the executor does not improvise it mid-phase.
  Current evidence: the child spawns (`broker: spawned child`, `app_container=false`, `BrokerLaunch`
  arm) and the broker blocks in `WaitForSingleObject`, but keystrokes never echo and no `child
  exited` line appears — so the process starts fine and only ConPTY plumbing fails to render. This is
  **distinct** from the historical `0xC0000142` block. See
  `.planning/debug/resolved/broker-receipt-not-written.md` §Residual item 2.

- **D-11 (LOCKED): The cutoff is evidence-based, not clock-based.**
  Stop condition: **the failing call is identified** — which API returns what, on which side of the
  broker — **or root cause is provably not reachable from this host**. No fixed number of cycles.
  Rationale: a hard clock risks stopping one cycle short of an answer and leaving a partial diagnosis,
  which is exactly the kind of record that decays. Matches how `/gsd:debug` already operates.

- **D-12 (LOCKED): Blast radius is established as part of root cause, before either branch fires.**
  The diagnosis must answer whether this affects **every Windows broker-path user** or **only this
  dev host**. It changes severity, the wording of any recorded limit, and whether this deserves to
  jump the queue. Direct lesson from last session: the macOS `nono shell` `setpgid`/`setsid` defect
  sat behind a "this host" framing for months and turned out to break `nono shell` for **every**
  macOS user (`_exit(126)`). Do not repeat that framing error.

- **D-13 (harness gotcha, from the same evidence doc):** `nono` prefers `$PWD` over `current_dir()`
  (`sandbox_prepare.rs:403-415`), and git-bash's exported `PWD` leaks through PowerShell and
  overrides `-WorkingDirectory`. **Any repro script must `Remove-Item Env:PWD` first.**

### Drift protection

- **D-14 (LOCKED): Pin the falsifiable claims only.**
  - **BOUND-01** — the per-path payload claim (D-09) gets a **discovery-based test** that fails when
    a payload-touching call site appears outside the documented set.
  - **BOUND-02** — **reuses the existing anchor**; do not add a second one. The no-minifilter claim
    is already pinned in code: `crates/nono-cli/src/exec_strategy_windows/layer_registry.rs:1012-1018`
    carries the `MinifilterAbsence` row with the justification string *"ADR-65: no minifilter exists;
    per-file read policy inside one directory is explicitly not claimed"*, and
    `crates/nono-cli/src/agent_daemon/launch.rs:3833-3851` asserts it must classify `NotApplicable`,
    never `Unconfirmed`.
  - **BOUND-03** — the six rulings stay **prose**. A ruling is a decision; no code can falsify it.

  Pin what code can contradict, and nothing else.

- **D-15 (LOCKED — BLOCKING on the discovery test): built BY CLASS, with a perturbation proof.**
  The test enumerates payload-touching sites **by class** across the proxy crate — anything that reads
  or mutates a request/response body — and **never by naming known functions**. The plan MUST include
  a **perturbation proof**: introduce a synthetic new payload-touching call site, confirm the test
  goes **RED**, revert.
  Rationale, and this is not hypothetical in this repo: P115's DRAIN-06 test scanned one function
  **by name** and was blind by construction on the second SPIFFE path; P117 then hit the same
  mechanism three gap-closure rounds running, each round's fix producing the next round's blocker.
  The standing rule from that history — **plan by CLASS, not by finding; demand a perturbation proof
  on every discovery test** — is binding here. A by-name allow-list of today's call sites is an
  explicitly rejected shape.

### Claude's Discretion

- Exact nav slug and `docs/docs.json` placement for `security-boundary.mdx`.
- Exact wording of the one-sentence Unix-scope disclaimer (D-03).
- Which surface carries the single product pointer (D-04) — `nono receipt verify` output vs the run
  banner — chosen by whichever is the more durable, lower-noise location.
- Section ordering within `proj/ADR-119`.

### Reviewed Todos (not folded)

Three pending todos matched at score 0.6, all on generic keyword overlap (`host`, `phase`, `2026`,
`fix`) rather than subject matter. **None folded** — all recorded as considered:

- `20260611-msi-vcredist-prereq.md` — packaging prerequisite; unrelated to BOUND-01/02/03.
- `20260611-poc-cert-broker-clean-host.md` — broker spawn on a clean host; genuinely adjacent to the
  carried shell defect (same subsystem), but folding it would widen a phase that already carries a
  diagnosis branch.
- `20260816-ci-gates-outlived-their-scope.md` — libdbus, the Phase 102 rename tail, the floating
  toolchain. **Already tracked** as an operator carried item from the 2026-09-07 CI drain; folding
  here would duplicate that tracking.

</decisions>

<canonical_refs>
## Canonical References

**Downstream agents MUST read these before planning or implementing.**

### The six techniques and the phase's own framing
- `.planning/NONO_WINDOWS_DESIGN_REVIEW_FUTURE_PHASE_v0.1.md` §4 — the **verbatim source** of the six
  state-of-the-art techniques BOUND-03 must rule on. §2 (the structural observation), §3 G-WIN-2
  (egress content-blindness — BOUND-01's origin), §3 G-WIN-3 (the minifilter as the load-bearing
  gap — BOUND-02's origin), §5 items 5 and 6 (this phase, as originally scoped).
  ⚠ **This file is currently UNTRACKED in git.** Its disposition is an open operator item; do not
  assume a planner on another machine can read it.
- `.planning/REQUIREMENTS.md` — BOUND-01/02/03 text (lines 131-133), the v3.7 architecture invariants
  block (lines 103-113), and the Out of Scope table (lines 162-171).
- `.planning/ROADMAP.md` §"Phase 119" (lines 411-421) — goal, SC1-SC4, and the carried-defect caveat.

### The ADR-65 verdict (BOUND-02's mandatory citation)
- `.planning/architecture/adr-65-minifilter-go-no-go.md` §6 "Decision — Go/No-Go verdict" — the
  literal verdict text and the five-input scoring table. **Quote it, do not paraphrase.** §"File path
  note" (lines 149-153) carries the D-46-A2 placement lock that D-02 preserves.
- `.planning/architecture/adr-65-latency-appendix.md` — the raw latency tables (SPAN-A/B medians
  0.553/0.569 ms, ~900× under the 500 ms fail-open envelope) that D-08 of that ADR split out.

### Existing security docs (edit targets)
- `docs/cli/internals/security-model.mdx` — 419 lines, **published**, canonical. Documents only
  Landlock/Seatbelt; §"Network Proxy Security Model" (line 346) has an Enforcement Layers table with
  **no Windows row**; §"Summary" (line 411) makes unqualified platform-neutral claims. Gets the
  cross-link plus the D-03 Unix-scope disclaimer.
- `docs/cli/development/windows-security-model.mdx` — 220 lines. §"Selected Primitives",
  §"Windows Supervised Boundary", §"Design Rules". Gets the cross-link.
  ⚠ Its directory is **gitignored-but-tracked** — use `git add -f`.
- `docs/docs.json` — nav manifest; `cli/internals/security-model` at line 71,
  `cli/development/windows-security-model` at line 92. The new page needs an entry.

### Layer contract and existing anchors (D-14 reuses these — do not duplicate)
- `proj/SPEC-windows-fail-direction-contract.md` — Phase 117's standing artifact. The boundary
  statement must not contradict the layer registry's own per-layer claims.
- `crates/nono-cli/src/exec_strategy_windows/layer_registry.rs:1012-1018` — the `MinifilterAbsence`
  row and its ADR-65 justification string. **This is BOUND-02's existing code anchor.**
- `crates/nono-cli/src/agent_daemon/launch.rs:1907, 1942, 3833-3851` — the assertions that
  `MinifilterAbsence` classifies `NotApplicable`, never `Unconfirmed` (D-21/ADR-65).
- `crates/nono/src/receipt.rs:74, 115` and `crates/nono/src/attestation.rs:117` — the core-side
  ADR-65 citations stating per-file read policy is explicitly not claimed.

### Payload-path facts (D-09 and D-15 depend on these being right)
- `crates/nono-proxy/src/` — `handle_reverse_proxy`, `resolve_capture_request_body`,
  `capture::resolve_request_nonce_fields`, `CapturePhantomStore::resolve`, and the
  credential-injection path. These are the **declared-field** rewrite sites D-09 must describe and
  D-15 must enumerate by class.
- `proj/ADR-114-oauth-capture-disposition.md` — the capture disposition and its declared scope.

### Prior-phase disposition ADRs (the shape D-05/D-07 follow)
- `proj/ADR-116-tool-sandbox-disposition.md` — the reference shape: verdict, symmetric scoring,
  **5 reversal triggers**, consequences.
- `proj/ADR-111-resource-limits-boundary.md`, `proj/ADR-113-spiffe-disposition.md` — the
  "permanent named scope boundary" shape REQUIREMENTS cites for this class of decision.

### The carried defect
- `.planning/debug/resolved/broker-receipt-not-written.md` §"Residual items" item 2 — the only
  written evidence for the `nono shell` render failure; item 3 carries the D-13 `$PWD` harness gotcha.

### Process gates
- `CLAUDE.md` — the cross-target clippy MUST (any cfg-gated Unix edit needs both local gates GREEN;
  PARTIAL→CI is not the default).
- `.planning/templates/cross-target-verify-checklist.md` — the single source of truth for that runbook.

</canonical_refs>

<code_context>
## Existing Code Insights

### Reusable Assets
- **`MinifilterAbsence` registry row + its `NotApplicable` assertions** — BOUND-02's claim is already
  anchored in code across three files. D-14 reuses this rather than building a parallel pin.
- **Phase 117/118 meta-test machinery** — `crates/nono-cli/tests/layer_registry_meta_test.rs` and the
  discovery-based source-scan suites are the working precedent for D-15's class-based test. Read them
  for the discovery idiom before writing a new one.
- **`proj/ADR-116` structure** — verdict + reasoning + reversal triggers is a shape that already
  passed a verification gate in this repo; ADR-119 mirrors it.
- **Existing `docs/cli/internals/` page conventions** — frontmatter (`title:`), heading depth, and
  table style are established across `security-model.mdx`; the new page should be indistinguishable
  in form.

### Established Patterns
- **Documents get pinned to code when code can falsify them** (117/118). D-14 applies the rule and
  D-15 constrains how.
- **Discovery over allow-list, always.** Two failures in this repo came from by-name scanning; the
  standing rule is plan by class and prove by perturbation.
- **Quote literal verdict text, never paraphrase** — set by Phase 116 for ADR-65 specifically.
- **Receipts and security events are content-free** — the boundary page describes containment, never
  what a process did. The one product pointer (D-04) must not become a content channel.

### Integration Points
- `docs/docs.json` nav — new page entry.
- Whichever CLI surface carries the D-04 pointer (`nono receipt verify` output or the run banner) —
  a user-visible string change, so it needs a test that pins the pointer's presence.
- `crates/nono-proxy/` — read-only for D-09's accuracy; **written** only by D-15's new test.
- The `nono shell` broker path (`crates/nono-shell-broker/`, `exec_strategy_windows/`) — touched only
  if D-10 branches to *fix*.

</code_context>

<specifics>
## Specific Ideas

- **The page's job is to be falsifiable-proof.** Every claim on `security-boundary.mdx` should be one
  a reader could try to disprove by reading source — and fail. That is why D-09 splits the payload
  claim per path rather than stating the requirement's flat wording.

- **"Decisions, not omissions"** is the literal test for BOUND-03, taken from §4's own closing line:
  *"the value of the review is a written 'considered, deferred, because —' for each, so the 1.0
  security model is a set of decisions rather than a set of omissions."* D-07's reversal trigger is
  what turns a deferral into a decision.

- **RCPT-02's undisclosed limitation is the model for D-04.** Phase 118 shipped a real, accepted
  limitation (a clean tail-record deletion is undetectable by a keyless chain with no external
  anchor) whose text lives only in planning docs and is never shown to an operator. That is the
  precise shape BOUND-01 exists to prevent, and it should be named on the new page.

- **Two rules will look like drift to a planner and are not.** (a) ADR-65 stays in
  `.planning/architecture/` while ADR-119 goes in `proj/` — D-02 and D-06 are both deliberate.
  (b) BOUND-02 gets no new test — D-14 reuses an anchor that already exists.

- **Ordering hint:** D-08's PPL probe and D-10's shell diagnosis are the two items with unknown
  outcomes. Everything else (the page, the ADR, the cross-links) can be written against known facts.
  Sequencing the unknowns early keeps the writing from being rewritten.

</specifics>

<deferred>
## Deferred Ideas

- **Full cross-platform reconcile of `docs/cli/internals/security-model.mdx`** — restructuring it so
  Windows is a first-class backend alongside Landlock/Seatbelt. Genuinely fixes the page's Unix-only
  framing, but it is a large docs project against 419 lines and would swamp the three BOUND
  requirements. 119 ships a one-sentence scope disclaimer (D-03) instead. Candidate for its own phase.

- **Surface every stated limit at its own point of use** — `nono receipt verify` discloses the
  tail-deletion gap, the Windows path discloses no-per-file-read, the proxy discloses payload
  blindness. Most honest and most useful outcome; each disclosure is a code change needing its own
  test. 119 ships **one** pointer (D-04). Natural successor work.

- **Six separate technique ADRs** (one per §4 item) instead of one ADR-119 — each independently
  revisable and citable, which matches how they would actually be revisited. Rejected as heavy for
  what §4 calls "an afternoon"; revisit if any single ruling grows enough to need its own document.

- **Per-technique cost/benefit scoring tables** in ADR-65's shape (security gap closed, cert cost,
  maintenance burden, risk signal) for all six techniques — most rigorous, substantially more than an
  afternoon. D-07 ships verdict + reasoning + reversal trigger instead.

- **A doc↔ADR consistency meta-test** (page summary table vs `proj/ADR-119` row count and verdicts).
  A real risk of the two-artifact shape D-05 chose, but doc-parsing tests are brittle and it would be
  more machinery guarding prose than the prose is worth.

- **Publishing ADR-65 itself as a docs page** so BOUND-02's citation is a live link. Best for an
  external reader; creates a second copy that can drift from the `.planning/` original — the exact
  class DRAIN-02/03 exist because of. D-02 quotes inline instead.

### Reviewed Todos (not folded)
- `20260611-msi-vcredist-prereq.md` — packaging prerequisite; out of scope for a boundary phase.
- `20260611-poc-cert-broker-clean-host.md` — adjacent to the carried shell defect (same subsystem)
  but not folded; the diagnosis under D-10/D-12 may reference it if a clean-host data point is needed.
- `20260816-ci-gates-outlived-their-scope.md` — already tracked as a standing operator carried item;
  folding would duplicate tracking.

</deferred>

---

*Phase: 119-Security-Model Boundary Statement + State-of-the-Art Decision Log*
*Context gathered: 2026-09-07*
