---
created: 2026-10-21T00:00:00.000Z
title: Phase 126 deferrals — literal directory deny ignores links inside it; label applied by path string after the overlap check
area: cli-windows
files:
  - crates/nono-cli/src/deny_model.rs (literal vs glob hop contracts)
  - crates/nono/src/path.rs (link walk, canonical hops)
  - crates/nono-cli/src/exec_strategy_windows/ (SetNamedSecurityInfoW label application)
  - .planning/phases/126-path-semantics-adaptations/126-REVIEW-ROUND4.md (WR-01, WR-04)
---

## Problem

Deferred by the operator from Phase 126 round 5 (2026-10-21) as design questions; no later
phase owns them yet.

**R4 WR-01: a literal directory deny does not catch links inside it.** With a literal deny of
`proj` and a junction `proj\app -> other\app`, a grant of `other\app` is accepted. A glob deny
refuses the same grant since R3 CR-04 (derived glob roots), so the literal and glob rules now
follow different contracts. Every OS backend scopes a deny to the physical object, so this is
not a regression, but it makes the literal hop-spelling work a speed bump. Closing it means
scanning every denied directory (including built-in group denies) for links at each launch,
which costs startup time. Decide: scan, accept as documented limit, or move to identity-based
comparison.

**R4 WR-04: time-of-check/time-of-use gap.** The overlap check judges canonical paths, but
mandatory labels are applied later by path string with `SetNamedSecurityInfoW`, which follows
reparse points. Nothing re-validates or applies the label by handle. Same class as the earlier
label-application concern.

**Related follow-up from round 5:** R4 CR-01 (UNC loopback aliases) was closed narrowly by
refusing UNC/device grants while any deny is active. Comparing by file identity (volume serial
+ FileId) is the stronger fix and would also bear on WR-01.

## Solution

Not decided. Candidate: one follow-up phase that moves the deny overlap check and label
application to handle/FileId identity, which addresses WR-01, WR-04 and the CR-01 long-term fix
together.
