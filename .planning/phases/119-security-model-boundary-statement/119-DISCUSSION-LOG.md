# Phase 119: Security-Model Boundary Statement + State-of-the-Art Decision Log - Discussion Log

> **Audit trail only.** Do not use as input to planning, research, or execution agents.
> Decisions are captured in CONTEXT.md — this log preserves the alternatives considered.

**Date:** 2026-09-07
**Phase:** 119-security-model-boundary-statement
**Areas discussed:** Artifact placement & audience, Decision-log shape, The carried `nono shell` defect, Drift protection

---

## Artifact placement & audience

### Q1 — Where should the boundary statement live?

| Option | Description | Selected |
|--------|-------------|----------|
| New dedicated published page | A single canonical `docs/cli/internals/security-boundary.mdx` covering BOUND-01 + BOUND-02, linked from both existing security-model docs. One URL to hand a downstream consumer. Costs a nav entry; risks a third doc drifting. | ✓ |
| Extend `internals/security-model.mdx` | Add a normative "What nono does not govern" section to the existing 419-line published page. Highest discoverability; forces fixing its Windows blind spot. No new nav, no third doc. | |
| Split by platform scope | BOUND-01 (cross-platform) into `internals/security-model.mdx`; BOUND-02 (Windows/ADR-65) into `development/windows-security-model.mdx`. Most honest scoping, but BOUND-02 lands in a gitignored-but-tracked dir nav-grouped under "development". | |

**User's choice:** New dedicated published page
**Notes:** BOUND-01's requirement text makes this a security decision rather than a filing one — the limit must be discoverable without reading the proxy source, so that no downstream consumer can over-claim content control. `internals/` also sidesteps the `docs/cli/development/` gitignored-but-tracked hazard.

### Q2 — BOUND-02 must cite ADR-65, but the published page can't link into `.planning/`. How should the citation resolve?

| Option | Description | Selected |
|--------|-------------|----------|
| Quote the verdict inline | Page states ADR-65's literal §6 verdict text and reasoning inline, cites `.planning/architecture/adr-65-minifilter-go-no-go.md` as provenance. Nothing moves; D-46-A2 untouched. | ✓ |
| Publish ADR-65 as a docs page | Render the ADR into docs so the citation is a live link. Best for an external reader; creates a second copy that can drift — the class DRAIN-02/03 exist because of. | |
| Cite by name only | "per ADR-65 (No-go/Conditional-go)", matching the 12 in-code citations. Cheapest; a reader outside the repo cannot recover the reason, which is what BOUND-02 prevents. | |

**User's choice:** Quote the verdict inline
**Notes:** Verified before the question was asked — `adr-65-minifilter-go-no-go.md:149-153` records the `.planning/architecture/` path per ratified decision **D-46-A2**, written explicitly "so the close gate does not flag a wrong-path miss." Promoting the file into `proj/` would put two ratified decisions in conflict, the same failure class as Cross.toml provisioning the libdbus that ci.yml asserted must be absent.

### Q3 — The canonical published security page documents ONLY Landlock/Seatbelt. How far does 119 go?

| Option | Description | Selected |
|--------|-------------|----------|
| Link + scope disclaimer | Both docs get a pointer to the new page, AND `internals/security-model.mdx` gains one sentence stating it describes the Unix backends. Small diff; closes a real over-claim. | ✓ |
| Link only | Add a pointer and change nothing else. Strictly in scope; leaves the Unix-only framing as a latent over-claim for a later phase. | |
| Full cross-platform reconcile | Restructure the page so Windows is a first-class backend. Fixes the omission but is a large docs project that would swamp three BOUND requirements. | |

**User's choice:** Link + scope disclaimer
**Notes:** Scouting found the page's §"Network Proxy Security Model" Enforcement Layers table has **no Windows row** and its §"Summary" makes unqualified platform-neutral claims. Full reconcile deferred.

### Q4 — Does the boundary need to be reachable from the product, or is the docs page sufficient?

| Option | Description | Selected |
|--------|-------------|----------|
| Docs page only | BOUND-01/02/03 satisfied by the page. Keeps 119 docs-only; the CLI stays silent about what it does not govern. | |
| Docs + one CLI pointer | Page is canonical plus one durable product pointer naming the boundary doc. Answers RCPT-02's "lives only in planning docs" gap. Makes 119 a small code phase. | ✓ |
| Docs + surface each limit where it bites | Every limit disclosed at its own point of use. Most honest and most useful; materially larger, each disclosure needs its own test. | |

**User's choice:** Docs + one CLI pointer
**Notes:** This is the decision that makes Phase 119 a code phase, so the milestone's `/gsd:code-review` invariant applies.

---

## Decision-log shape

### Q1 — What form do the six §4 rulings take?

| Option | Description | Selected |
|--------|-------------|----------|
| One `proj/ADR-119` + page summary | Six rulings with reasoning in `proj/ADR-119-windows-technique-decision-log.md` (ADR-116 shape), compact summary table on the published page linking to it. | ✓ |
| Rulings live only in the published page | A single "Techniques considered" section with six subsections. Fewest artifacts; puts standing architectural decisions in a docs page, breaking the 111/113/114/116 pattern. | |
| Six separate ADRs | One per technique — independently revisable and citable. Six files for what §4 calls "an afternoon"; five of six will be short entries. | |

**User's choice:** One `proj/ADR-119` + page summary
**Notes:** Surfaced during the question: **D-46-A2's "`.planning/architecture/` is the v2.6+ ADR location" is superseded in practice** — ADR-74/86/87/98/100/108/111/112/113/114/116 all live in `proj/`. ADR-119 goes in `proj/`; ADR-65 staying put is a per-file note, not a rule.

### Q2 — What must each ruling contain to count as a decision rather than an omission?

| Option | Description | Selected |
|--------|-------------|----------|
| Verdict + reasoning + reversal trigger | The ADR-116 shape (which carries 5 reversal triggers). The trigger stops a "no" from silently becoming permanent. | ✓ |
| Verdict + reasoning | What §4 literally asks for. Cheapest and satisfies BOUND-03 as worded; leaves each ruling with no recorded signal for when to revisit. | |
| Verdict + reasoning + cost/benefit scoring | ADR-65's own scoring-table shape per technique, so all six are comparable. Most rigorous; six scoring tables is well beyond an afternoon. | |

**User's choice:** Verdict + reasoning + reversal trigger

### Q3 — SC4 wants the supervisor's OWN protection posture. Measured or reasoned?

| Option | Description | Selected |
|--------|-------------|----------|
| Measure live, record the result | Probe from a contained child whether the supervisor can be opened for `PROCESS_VM_WRITE` / `PROCESS_TERMINATE` / `SetThreadContext`; record what came back. Non-elevated session can still run a Low-IL → Medium-IL probe. | ✓ |
| Reason from the mandatory-integrity model | State the posture from NO_WRITE_UP semantics and cite the Windows contract. Fast; a claim about enforcement that nothing in this phase confirms. | |
| Measure and pin with a test | Run the probe AND land it as a regression test. Strongest; adds a Windows-only test with real spawn cost. | |

**User's choice:** Measure live, record the result
**Notes:** Asserting from design is exactly the honesty gap CINT-02 exists to prevent — the fork has already shipped one instance of "reports enforcing while a layer is silently inert."

### Q4 — How precise should the payload-blindness claim be, given the reverse-proxy path does touch payload?

| Option | Description | Selected |
|--------|-------------|----------|
| Per-path claim | CONNECT/tunneled routes payload-blind by construction; reverse-proxy routes terminate TLS and read/rewrite specific DECLARED fields but police no content. | ✓ |
| Flat claim, matching requirement text | Say what BOUND-01 literally says, without carving out the reverse-proxy path. Shortest; falsifiable by reading `route.rs`. | |
| Flat claim + capability-not-policy footnote | Flat headline plus a footnote noting payload ACCESS without payload POLICY. Clean message; footnoted caveats are the ones readers skip. | |

**User's choice:** Per-path claim
**Notes:** Raised because Phase 114's `resolve_capture_request_body()` actually reads and rewrites request bodies in `handle_reverse_proxy`'s real path — a flat "never sees payload" would be disprovable from source on the one page whose purpose is trustworthiness about limits.

---

## The carried `nono shell` defect

### Q1 — Fix it here or record it as a limit?

| Option | Description | Selected |
|--------|-------------|----------|
| Time-boxed root cause, then branch | Diagnose to root cause, then fix if plumbing / record if structural. Branch rule written into CONTEXT so the executor doesn't improvise. | ✓ |
| Fix it in Phase 119 | Commit to landing a working interactive `nono shell`. Open-ended risk: if structural, three BOUND requirements get held hostage to a ConPTY investigation with no known floor. | |
| Record as a limit, no fix | Name it on the page with the evidence link, route the fix to its own debug task. Tightly scoped; ships a documented-broken interactive shell. | |

**User's choice:** Time-boxed root cause, then branch
**Notes:** Prior art cuts both ways — the interactive TUI was OS-blocked once before (`0xC0000142`), which drove the pivot to sandbox-the-tools; but this failure is different (process starts fine, broker reaches `WaitForSingleObject`, only ConPTY rendering fails). We genuinely cannot tell which class it is yet.

### Q2 — What is the cutoff, and what decides "structural" vs "plumbing"?

| Option | Description | Selected |
|--------|-------------|----------|
| Evidence-based cutoff | Diagnose until the failing call is identified (which API returns what, on which side of the broker) or root cause is provably unreachable from this host. No clock. | ✓ |
| One debug cycle | A single `/gsd:debug` session, then land or record. Hard bound; risks stopping one cycle short and leaving a partial diagnosis that decays. | |
| Fix only if it does not touch enforcement code | Scope-based: fix freely in ConPTY/stdio plumbing, stop if a fix would touch token construction, broker trust gating, or label application. Says nothing about how long to look. | |

**User's choice:** Evidence-based cutoff

### Q3 — Does 119 establish blast radius?

| Option | Description | Selected |
|--------|-------------|----------|
| Determine it as part of root cause | The diagnosis must answer whether this hits every Windows broker-path user or only this dev host, before either branch fires. | ✓ |
| Assume universal | Write it up as affecting every Windows broker-path user unless proven otherwise. Fail-secure framing; could overstate a limit on a page about accuracy. | |
| Record only what the evidence shows | State the observed condition and the host, generalizing nothing. Honest and cheapest; leaves a reader unable to tell whether the feature works for them. | |

**User's choice:** Determine it as part of root cause
**Notes:** Direct lesson from the 2026-09-07 session — the macOS `nono shell` `setpgid`/`setsid` defect sat behind a "this host" framing for months and was in fact breaking `nono shell` for every macOS user.

---

## Drift protection

### Q1 — Which BOUND claims get pinned to code?

| Option | Description | Selected |
|--------|-------------|----------|
| Pin the falsifiable claims only | BOUND-01's per-path payload claim gets a discovery-based test; BOUND-02 reuses the existing `MinifilterAbsence` anchor; BOUND-03's rulings stay prose. | ✓ |
| Prose only | No new tests — kept honest by the code-review gate. Cheapest; reproduces the class DRAIN-02/03 exist because of. | |
| Pin all three, including doc/ADR consistency | Adds a meta-test that the page's summary table and `proj/ADR-119` stay in agreement. Prevents two-artifact drift; more machinery guarding prose than the prose is worth. | |

**User's choice:** Pin the falsifiable claims only
**Notes:** Established during scouting that BOUND-02's claim is **already** anchored — `layer_registry.rs:1012-1018` carries the `MinifilterAbsence` row with an ADR-65 justification string, and `launch.rs:3833-3851` asserts it must classify `NotApplicable`, never `Unconfirmed`.

### Q2 — How must the payload-touching discovery test be built?

| Option | Description | Selected |
|--------|-------------|----------|
| By class + perturbation proof | Enumerate payload-touching sites by CLASS across the proxy crate, never by naming known functions; plan must add a synthetic call site, confirm RED, revert. | ✓ |
| Allow-list of known call sites | Name today's payload-touching functions and assert the set is unchanged. Simple; the by-name shape that has now failed twice in this repo. | |
| Pin the declarative surface instead | Assert over `CaptureConfig`-declared fields and credential-injection routes rather than call sites. Less brittle; would miss a payload path added outside the declarative mechanism. | |

**User's choice:** By class + perturbation proof
**Notes:** P115's DRAIN-06 test scanned one function by name and was blind by construction on the second SPIFFE path; P117 then hit the same mechanism three gap-closure rounds running.

---

## Todo Cross-Reference

Three pending todos matched at score 0.6, all on generic keyword overlap. First response selected
"None" **and** all three simultaneously; disambiguated with a follow-up.

| Option | Description | Selected |
|--------|-------------|----------|
| Record all three as reviewed | None enter scope; logged with reasons so a future phase sees they were considered. | ✓ |
| Fold all three into scope | Turns a boundary-statement phase into a mixed packaging/CI/docs phase and duplicates existing tracking. | |
| Fold only the broker todo | `20260611-poc-cert-broker-clean-host.md` is adjacent to the carried shell defect. | |

**User's choice:** Record all three as reviewed

## Claude's Discretion

- Exact nav slug and `docs/docs.json` placement for `security-boundary.mdx`.
- Exact wording of the one-sentence Unix-scope disclaimer.
- Which surface carries the single product pointer — `nono receipt verify` output vs the run banner.
- Section ordering within `proj/ADR-119`.

## Deferred Ideas

- Full cross-platform reconcile of `docs/cli/internals/security-model.mdx`.
- Surface every stated limit at its own point of use (receipt verify, Windows path, proxy).
- Six separate technique ADRs instead of one.
- Per-technique cost/benefit scoring tables in ADR-65's shape.
- A doc↔ADR consistency meta-test.
- Publishing ADR-65 itself as a docs page.
- Reviewed-not-folded todos: `20260611-msi-vcredist-prereq.md`,
  `20260611-poc-cert-broker-clean-host.md`, `20260816-ci-gates-outlived-their-scope.md`.
