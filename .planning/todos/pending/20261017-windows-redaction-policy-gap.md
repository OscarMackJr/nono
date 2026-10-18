---
created: 2026-10-17T00:00:00.000Z
title: Windows ignores user and profile redaction extras in session metadata
area: cli-windows
files:
  - crates/nono-cli/src/exec_strategy_windows/mod.rs:1221-1236 (ScrubPolicy::secure_default())
  - crates/nono-cli/src/exec_strategy_windows/ (SupervisorConfig has no redaction_policy)
---

## Problem

Phase 123 plan 14 (#1917, INTEG-06) added `[redaction].extra_env_vars` (user config) and
`diagnostics.redaction.extra_env_vars` (profile). The Unix supervised path threads the merged
policy through. The Windows supervisor builds its scrub policy from
`ScrubPolicy::secure_default()`, and the Windows `SupervisorConfig` has no `redaction_policy`
field. So on Windows every user and profile redaction extra is silently ignored in session
metadata.

The secure defaults still redact. Only the user-added extras are missed. That is a partial
delivery on Windows, not a fail-open of the defaults. No later phase owns this.

Operator decision (2026-10-17, Phase 123 close): accept it for Phase 123 and schedule a follow-up.

## Solution

Add `redaction_policy` to the Windows `SupervisorConfig`. Thread the merged policy from
`launch_runtime` / `supervised_runtime` the same way the Unix path does, and use it in place of
`secure_default()`.

Add a test proving that a profile `extra_env_vars` entry is redacted in the Windows session
metadata, with a perturbation proof: restore `secure_default()` and the test must go red.

Refs: 123-VERIFICATION.md, 123-INTEG06-DISPOSITIONS.md (Follow-ups), 123-PERTURBATION-EVIDENCE.md.
