# Phase 123: Pack, Profile, Snapshot, and Audit Integrity - Discussion Log

> **Audit trail only.** Do not use this file as input to planning, research, or execution agents.
> The decisions are captured in CONTEXT.md. This log keeps the alternatives that were considered.

**Date:** 2026-10-17
**Phase:** 123-pack-profile-snapshot-and-audit-integrity
**Areas discussed:** Pack name grammar, Audit failure semantics, Links & reparse points, Globs + Windows %VAR%

---

## Pack name grammar

| Question | Options | Selected |
|---|---|---|
| Grammar strictness | Windows-safe set / Upstream parity (`.`/`..` only) / Tight lowercase allowlist | Windows-safe set |
| Containment proof | Grammar + component check vs canonicalized store root / Grammar only / Canonicalize install dir | Both checks |
| Existing invalid-name pack | Fail closed on use, remove still allowed / Warn and continue / Auto-quarantine | Fail closed on use |

## Audit failure semantics

| Question | Options | Selected |
|---|---|---|
| Audit write fails before an approved action | Deny the action / Proceed and mark the session unrecorded | Deny the action |
| Exit code when the child is OK but finalization fails | Dedicated code / Generic 1 | Dedicated code |
| Child non-zero AND finalization fails | Child code + loud stderr line / Finalization code always wins | Child code + stderr line |

## Links & reparse points

| Question | Options | Selected |
|---|---|---|
| Which reparse points are not traversed | Every reparse point / Name-surrogates only | Every reparse point |
| How a skipped link is recorded | Record the link, not its target / Skip silently / Warn per link | Record the link |
| Unreadable entry in dir-size | Counted-unreadable, and cleanup won't delete / Hard error | Counted-unreadable |

## Globs + Windows %VAR%

| Question | Options | Selected |
|---|---|---|
| #1692 globs vs the Phase 122 grammar | Env-var half only / Both halves through the core grammar / Skip entirely | Env-var half only |
| #1749 variable syntax | `$WORKDIR`/`$HOME` everywhere / Both forms on Windows / Native form per OS | `$VAR` everywhere |
| Remaining INTEG-06 default | Absorb after a symbol-level read / Call out specific PRs | Absorb after read |

## Claude's Discretion

- INTEG-05 golden-vector fixture location, format and regeneration (completeness and perturbation are required).
- Plan split, waves and error wording.

## Deferred Ideas

- Hostname glob patterns (#1692 hostname half).
- `%VAR%` expansion in Windows hook paths.
