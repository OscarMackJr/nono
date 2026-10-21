# Phase 126: Path-Semantics Adaptations - Discussion Log

> **Audit trail only.** Do not use as input to planning, research, or execution agents.
> Decisions are captured in CONTEXT.md — this log preserves the alternatives considered.

**Date:** 2026-10-20
**Phase:** 126-path-semantics-adaptations
**Areas discussed:** What deny means on Windows, #2019 spike scope, Glob canonicalization rules, WPATH-02 bundle dispositions

**Pre-discussion finding (code read):** `validate_deny_overlaps` is a no-op off Linux. On Windows, deny-within-allow looked unenforced, which framed every area below.

---

## What deny means on Windows

| Option | Description | Selected |
|--------|-------------|----------|
| Refuse to start | Linux parity; overlap check runs on Windows; no new read claim | ✓ |
| Deny ACE where possible, else refuse | Package-SID deny ACE on the AppContainer arm only; a new per-path read claim | |
| Warn only | Today's behaviour plus a warning; fails open | |

| Option | Description | Selected |
|--------|-------------|----------|
| Fix the data | Narrow built-in allows/denies; test asserts no Windows built-in has deny-within-allow | ✓ |
| Exempt built-ins | Refuse only for user-authored rules | |

| Option | Description | Selected |
|--------|-------------|----------|
| One shared check, every launch path | Class rule plus a structural test | ✓ |
| Direct/supervised only | Defer daemon/hook | |

## #2019 spike: scope if 'yes'

| Option | Description | Selected |
|--------|-------------|----------|
| Refuse unless deny overridden | The file cap under a deny is caught by the overlap check | ✓ |
| Upstream semantics: grant wins, recorded | EffectiveDenyPolicy/AppliedBypass | |
| User grants win, built-in never | | |

| Option | Description | Selected |
|--------|-------------|----------|
| RED test + fix in 126 | | ✓ |
| Failing test only, fix deferred | `#[ignore]` + FUT row | |

| Option | Description | Selected |
|--------|-------------|----------|
| All three platforms | Shared policy.rs | ✓ |
| Windows only | | |

## Glob canonicalization rules

| Option | Description | Selected |
|--------|-------------|----------|
| Canonicalize, then fold case | Final-path resolution on both sides, then case-insensitive component compare | ✓ |
| Lexical normalize only | Misses 8.3 names and junctions | |

Reject forms (multi-select): ADS syntax ✓, Drive-relative ✓, Device/NT namespaces ✓, 8.3 segments in patterns ✓

| Option | Description | Selected |
|--------|-------------|----------|
| At launch, plus a static subtree check | The glob's literal prefix is a deny root for overlap | ✓ |
| At launch only | Upstream parity; mid-session matches are residual | |

| Option | Description | Selected |
|--------|-------------|----------|
| Accept UNC, case-folded, refuse on resolve failure | | ✓ |
| Reject UNC in deny globs | | |
| You decide | | |

Follow-up: glob deny = a launch-time safety assertion, never an in-tree carve-out → **Accept + document** ✓ (alternative: launch-time expansion only).

## WPATH-02 bundle dispositions

| Item | Options | Selected |
|------|---------|----------|
| #1776 reparse | Classify by name-surrogate bit / Follow symlink+junction, fail on any other tag | Name-surrogate bit ✓ |
| #1521 argv | Exec path lossless, display escaped / Refuse non-Unicode | Lossless + escaped ✓ |
| #1564 PWD/cwd | Fix PWD + strip stale `=X:` vars / PWD only / SKIP | Fix PWD + strip ✓ |
| #1807 ACL copy | Attributes only, DACL inherits / Copy source DACL / You decide | Attributes only ✓ |

## Claude's Discretion

- Factoring of the comparison helper (core versus CLI, within ADR-86), the `MAX_SYMLINK_HOPS` value, and the wording of the error messages.

## Deferred Ideas

- Package-SID deny ACE enforcement on the AppContainer arm (needs ADR-65/119 re-ratification).
- Upstream's EffectiveDenyPolicy/AppliedBypass model (not adopted).
- Any boundary-doc over-claim found by D-04 goes to the operator.
