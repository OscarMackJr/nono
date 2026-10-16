---
quick_id: 261015-v4e
status: complete
date: 2026-10-15
---

# Quick 261015-v4e Summary: research note, fork strategy takeaways

Wrote `261015-v4e-RESEARCH-NOTE.md`, which records the operator's eight 2026-10-15 takeaways in order. Each one is cross-referenced against the fork's existing specs and tagged with an evidence status: measured, third-party, code-read or unmeasured.

Findings from the cross-reference:
- **DNS has zero coverage.** Neither the fail-direction contract nor the wave-1 SPEC mentions name resolution (takeaway 7).
- **MXC has zero coverage.** No fork spec or ADR mentions it (takeaway 2).
- **The surrogate gap (takeaway 3) is unmeasured.** It is specified only as ASSUMED hypotheses in wave-1 WS3.
- **The parity framing is not in docs under that name.** The phrase "same principle, different SID" does not appear in fork docs. The framing it describes lives in quick 261014-jtz ("≈ fork design", "package SID vs user SID").
- **The fork's own verification layer is not yet fault-injected.** Takeaway 1's half-set class has a fork counterpart, F-1 (code-read, unconfirmed). Until WS1 runs, that layer is a claim rather than an asset.

Eight follow-up candidates, F1-F8, are listed in the note. None is scheduled; they are for the operator to place.

No code changed. No ROADMAP or REQUIREMENTS edits. STATE.md was hand-edited (Quick Tasks Completed row). Not pushed; the push hold persists.
