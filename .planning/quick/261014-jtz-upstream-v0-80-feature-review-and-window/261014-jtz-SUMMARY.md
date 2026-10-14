---
phase: quick-261014-jtz
plan: 01
status: complete
subsystem: upstream-sync-analysis
tags: [UPST13, FUT-08, ghsa, nep-0005, nep-0001, analysis-only]
requirements: [FUT-08]
key-files:
  created:
    - .planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md
    - .planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-SUMMARY.md
  modified: []
completed: 2026-10-14
---

# Quick 261014-jtz: Upstream v0.69.0..v0.80.0 feature review (UPST13 input)

One-liner: symbol-level ledger of 293 upstream commits, fork exposure verdicts for 6 GHSAs (the HIGH proxy path
bypass GHSA-8r33 is live in the fork), a 7-phase proposed UPST13 roadmap, and NEP-0005/NEP-0001 analysis.

## What was produced

`261014-jtz-UPST13-FEATURE-REVIEW.md` (about 620 lines), Sections 1-7: feature ledger (each row marked `[read]`
or `[idx]` evidence grade), advisory exposure with file:line, Uncovered-Window Finding cross-reference, proposed
roadmap with coverage check, NEP-0005 analysis, NEP-0001 impact, Not Incorporating, open operator decisions.

## Headline findings

- GHSA-8r33 (HIGH): fork vulnerable at both stages. `crates/nono-proxy/src/config.rs:1376-1393` `normalize_path`
  has no dot-segment handling and no `;` rejection; gate at `reverse.rs:119`. Same sites also lack
  `literal_separator` for `*` (#1828, `config.rs:1170,1314,1364`).
- GHSA-6542: vulnerable (`profile_runtime.rs:322` still `continue`s on missing path). GHSA-q7m6: vulnerable on
  macOS (`policy.rs:794` exact-path only). GHSA-222m/7cwr: Unix-tier only (module dead on Windows). GHSA-wjv5: not
  applicable (no tool-sandbox).
- Silent hardenings absent in the fork: allowlist-before-DNS, host normalization, `host:port` deny, pack `..`,
  silent dir-size errors, inverted port range.
- Uncovered-Window Finding: 12 commits re-examined; 5 already present or partial in the fork, 7 absent.
- NEP-0005 converges with the fork (AppContainer primary, WFP kernel fence, fail secure) and diverges on keying
  (package SID vs user SID) and persistence (service-mediated per-session filters vs persistent machine filters).
  The fork answers all six open questions; best idea to import is a surrogate-spawn test matrix.

## Deviations from Plan

None to scope. Evidence-grade note: part of the ledger uses a scripted identifier comparison (`[idx]`) rather
than a manual read; the document flags which rows need a confirming read in their owning phase.

## Constraints verified

No source, ROADMAP.md, REQUIREMENTS.md, PROJECT.md, or STATE.md edits; no commits; no gh writes or pushes.
`git status --short` shows only the quick dir and the previously untracked charter file.

## Self-Check: PASSED

Review file present; verify greps: table rows 182 (>=40), presence verdict lines 113 (>=20), GHSA mentions 24 (>=6),
`Uncovered-Window`, `NEP-0005`, `NEP-0001`, `Not Incorporating`, `Roadmap coverage check` all present.
