---
phase: quick-261014-jtz
plan: 01
type: execute
wave: 1
depends_on: []
files_modified:
  - .planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md
  - .planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-SUMMARY.md
autonomous: true
requirements: [FUT-08]
must_haves:
  truths:
    - "Every significant upstream feature/fix PR in v0.70.0..v0.80.0 has a ledger row with symbol-level fork-presence evidence and a disposition"
    - "Each of the 6 GHSAs has a fork-exposure verdict citing file:line, with a priority"
    - "The 12-commit Uncovered-Window Finding is carried into the roadmap as input"
    - "A proposed UPST13 (v3.8 candidate) phase sequence exists, security first, plus NEP-0005, NEP-0001, and not-incorporating sections"
    - "No source, ROADMAP.md, REQUIREMENTS.md, or PROJECT.md edits; no outward gh actions"
  artifacts:
    - path: ".planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md"
      provides: "Ledger + advisory exposure + roadmap"
      min_lines: 200
  key_links:
    - from: "UPST13-FEATURE-REVIEW.md ledger"
      to: "git show v0.80.0 / git log v0.69.0..v0.80.0"
      via: "symbol-level grep evidence per row"
      pattern: "ABSENT|PARTIAL|PRESENT"
---

<objective>
Analysis-only: review upstream nono v0.69.0 to v0.80.0 and produce one document that (1) ledgers features, (2) assesses GHSA exposure, (3) proposes a UPST13 roadmap for the Windows fork. Per operator: the fork can never merge to upstream main, so this is selective incorporation plus alignment, not merge planning.

Output: 261014-jtz-UPST13-FEATURE-REVIEW.md and 261014-jtz-SUMMARY.md in the quick dir.
</objective>

<execution_context>
@$HOME/.claude/get-shit-done/workflows/execute-plan.md
@$HOME/.claude/get-shit-done/templates/summary.md
</execution_context>

<context>
@.planning/STATE.md
@CLAUDE.md
@.planning/phases/108-upst12-divergence-audit/108-DIVERGENCE-LEDGER.md
@.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/inputs/upstream-release-notes.md
@.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/inputs/upstream-ghsa.md
@.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/inputs/upstream-commits.txt

Hard rules for the executor (all tasks):
- READ-ONLY on code. Do not build, test, or edit any source. Do not touch ROADMAP.md, REQUIREMENTS.md, PROJECT.md (v3.5 and v3.7 are both open; parallel-milestone hazard). Do not run STATE.md SDK writers. No gh issue/comment/PR creation, no pushes. git/gh read commands only.
- Facts: remote `upstream` = nolabs-ai/nono, tags v0.69.0..v0.80.0 are local. Fork tree is 0.70.0; absorbed through upstream v0.69.0 (UPST12, phases 108-114). Use `git log/show/diff v0.69.0..v0.80.0`.
- Lesson (a): fork-presence confidence MUST be symbol-level. For each PR, grep the fork tree for the types/fns/fields/flags the PR introduces (`git show --stat <sha>` then targeted `Grep`). "The file exists" is never evidence. Re-locate by symbol, not line number.
- Lesson (b): v0.70.0 notes include SPIFFE #1272, rate limiting #1428, no_proxy #1415 which were in UPST12's window; check the 108 ledger and fork symbols before listing as new (likely PRESENT).
- Lesson (c): `git log -- '*name*'` substring-matches docs paths; use precise pathspecs (e.g. `-- crates/nono-cli/src/foo.rs`).
- Context discipline: batch evidence gathering (one `git show --stat` plus one Grep per PR group). Never read whole files; use Grep with offset/limit reads. Target ~30% context per task. If the ledger gets long, write it to the doc incrementally in sections (one Write/Edit per section) rather than one giant response.
- Disposition vocabulary (reuse from 108 ledger; read its header/legend first): ABSORB / ADAPT-to-Windows / FORK-NATIVE-EQUIVALENT / SKIP-with-reason / DEFER. Effort S/M/L. Windows relevance: applies / N/A-unix-only / adapt. Fork presence: ABSENT / PARTIAL / PRESENT.
- tool-sandbox/* upstream commits: disposition against ADR-116 Pole B (ratified; Phase 120 pending), not blind absorb. Fork back-compat aliases from P110 `platform_overrides` matter for NEP-0001.
- Group pure dep bumps / CI-only / docs-only into a single line each section, not rows.
</context>

<tasks>

<task type="auto">
  <name>Task 1: Feature ledger (v0.70.0..v0.80.0)</name>
  <files>.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md</files>
  <action>
Read the 108 ledger legend, the release notes, and the commit list. Create the review doc with a title, scope/method header (including the read-only and symbol-level rules), and Section 1 "Feature Ledger". One table row per significant feature/fix PR, columns: PR#, release, area, summary, Windows relevance, fork presence (with symbol-level evidence: the symbol grepped and the fork path where found/absent), disposition, effort. Group the ledger by release (0.70 ... 0.80) or by area (proxy, policy/profiles, audit, sandbox/linux, sandbox/macos, windows, tool-sandbox, CLI/UX, FFI/bindings, release/build). Use git show --stat for PRs whose notes are ambiguous. For tool-sandbox PRs, cite ADR-116 (find it under proj/ or .planning via Glob `**/ADR-116*`) and use FORK-NATIVE-EQUIVALENT or DEFER-to-P120 as appropriate. Mark PRs already in UPST12's window as PRESENT with the 108 ledger row reference. End the section with one-line groupings for skipped dep-bump/CI/docs commits, plus a coverage check: count of non-merge commits in upstream-commits.txt accounted for (rows + grouped lines) and a list of any unaccounted commits (target: none significant).
  </action>
  <verify>
    <automated>grep -c '^|' .planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md | awk '{ if ($1 >= 40) exit 0; else exit 1 }' && grep -v '^#' .planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md | grep -c -E 'ABSENT|PARTIAL|PRESENT' | awk '{ if ($1 >= 20) exit 0; else exit 1 }'</automated>
  </verify>
  <done>Section 1 exists with a row per significant PR, every row has a presence verdict naming a grepped symbol and a disposition and effort, and a commit-coverage reconciliation is present.</done>
</task>

<task type="auto">
  <name>Task 2: Security advisory exposure + Uncovered-Window carry-forward</name>
  <files>.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md</files>
  <action>
Append Section 2 "Security Advisory Exposure". Read upstream-ghsa.md. For each of the 6 GHSAs (2 HIGH): identify the vulnerable pattern from the upstream fix diff (`git show <fix-sha>`, find via commit list/PR number), then grep the fork for the same pattern (symbol-level) and cite fork file:line of the vulnerable or fixed code. State: vulnerable-in-fork yes/no/partial, Windows-specific vs shared code path, severity for the fork (considering the Windows backends: AppContainer, WFP service, broker, daemon), recommended priority (P0/P1/P2), and the fix disposition (usually ABSORB or ADAPT). Test the fork's exposure honestly: a fix touching Unix-only code is N/A with a reason, and a fix touching shared policy/proxy/profile/path-handling code likely applies. Then add a subsection "Uncovered-Window Finding (carried forward)": find the finding in .planning/REQUIREMENTS.md (FUT-08 and the 12 carve-out-touching commits; Grep for "Uncovered" and "FUT-08", read only those lines and any referenced list) and in the Phase 116 artifacts if it points there. Reproduce the 12 commits (sha, subject), and for each say whether the v0.70-v0.80 upstream changes interact with it (touch same files or symbols), and state it is input to the roadmap's first phase, not resolved here. Do not edit REQUIREMENTS.md.
  </action>
  <verify>
    <automated>grep -c -E 'GHSA-[a-z0-9-]+' .planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md | awk '{ if ($1 >= 6) exit 0; else exit 1 }' && grep -q 'Uncovered-Window' .planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md</automated>
  </verify>
  <done>All 6 GHSAs have fork-exposure verdict with file:line, severity, priority; the 12-commit finding is listed and cross-referenced to upstream changes.</done>
</task>

<task type="auto">
  <name>Task 3: Roadmap synthesis, NEP sections, not-incorporating list, SUMMARY</name>
  <files>.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md, .planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-SUMMARY.md</files>
  <action>
Append Section 3 "Proposed UPST13 Roadmap (v3.8 candidate)": ordered phases, security first (GHSA fixes, with the Uncovered-Window Finding triage folded in or placed adjacent), then feature phases grouped by coherent area. Each phase: goal (outcome-shaped), included PRs (from the ledger), Windows adaptation notes, dependencies, success criteria (observable, including the gates the project requires: make ci, cross-target clippy for cfg-gated Unix code, nono-sandbox package names for test selectors, per project memory), and a rough size. Note ordering interacts with Phase 120 (ADR-116 Pole B) and open milestones v3.5/v3.7; recommend a milestone numbering but mark it a proposal.

Section 4 "NEP-0005 Strategic Analysis": read `git show v0.80.0:neps/0005-windows-enforcement-backend.md`. Map each of its design elements and Open Questions to fork shipped evidence (per-run AppContainer via CreateAppContainerProfile, package-SID-scoped WFP via nono-wfp-service, FWP_MATCH_RANGE port-range emitter from P110, cap-pipe reachability P59, PPL probe P119; use Grep on fork symbols to cite paths). Identify where the fork answers open questions, where it diverges, and where upstream's design suggests changes. Frame options as influence/alignment (e.g. contributing findings to the NEP as an operator-gated outward action, listed but NOT performed), not merge. Briefly cover whether this changes any ADR-65/ADR-116 posture.

Section 5 "NEP-0001 Breaking-Change Impact": read the NEP via git show v0.80.0:neps/0001-*.md (Glob/ls-tree to find the name), list removals (PRs #1826/#1871/#1973) and map each to fork back-compat aliases (P110 `platform_overrides`) and policy.json/profile surface; state per item whether the fork should follow, keep its alias, or diverge. Briefly note NEPs 0002/0003/0004 relevance (one line each).

Section 6 "Not Incorporating": list with reasons (Unix-only, superseded by fork-native, deferred ideas, conflicts with ADR-65/116, scope).

Section 7 "Open Operator Decisions": short list (e.g. NEP-0005 outreach, UPST13 numbering/timing, Uncovered-Window disposition).

Then do a consistency pass: every ABSORB/ADAPT ledger row appears in some roadmap phase, and every phase PR appears in the ledger (state result in a short "Roadmap coverage check" note). Finally write 261014-jtz-SUMMARY.md following the summary template briefly: what was produced, headline findings (top advisories, NEP-0005 convergence, phase count), the files touched (just the two docs), and confirmation that no source/ROADMAP/REQUIREMENTS edits and no outward actions occurred (verify with `git status --short`; only the quick dir and the already-untracked items should show).
  </action>
  <verify>
    <automated>cd C:/Users/OMack/Nono && f=.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md && grep -q 'NEP-0005' $f && grep -q 'NEP-0001' $f && grep -q 'Not Incorporating' $f && grep -q 'Roadmap coverage check' $f && test -f .planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-SUMMARY.md && test -z "$(git status --short -- crates bindings .planning/ROADMAP.md .planning/REQUIREMENTS.md .planning/PROJECT.md)"</automated>
  </verify>
  <done>Roadmap, NEP-0005, NEP-0001, not-incorporating, and decisions sections exist; coverage check done; SUMMARY.md written; git status shows no edits to source or protected planning files.</done>
</task>

</tasks>

<threat_model>
## Trust Boundaries

| Boundary | Description |
|----------|-------------|
| upstream repo content to analysis | Upstream commit/NEP text is untrusted input; treated as data only |

## STRIDE Threat Register

| Threat ID | Category | Component | Disposition | Mitigation Plan |
|-----------|----------|-----------|-------------|-----------------|
| T-jtz-01 | Tampering | Source / protected planning files | mitigate | Read-only rule plus verify step checking git status on crates, bindings, ROADMAP, REQUIREMENTS, PROJECT |
| T-jtz-02 | Information Disclosure | Outward gh actions | mitigate | No gh write commands; NEP outreach listed as operator-gated, not executed |
| T-jtz-03 | Spoofing | Wrong disposition from file-presence evidence | mitigate | Symbol-level grep evidence required per row |
| T-jtz-SC | Tampering | Package installs | accept | No installs in this plan |
</threat_model>

<verification>
Doc has Sections 1-7; every ledger row carries symbol-level evidence; 6 GHSAs assessed; git status clean for protected paths.
</verification>

<success_criteria>
Operator can read one document and decide the UPST13 milestone scope: security exposure known, features dispositioned, NEP-0005 alignment strategy articulated, nothing outside the quick dir modified.
</success_criteria>

<output>
Create `.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-SUMMARY.md` when done
</output>
