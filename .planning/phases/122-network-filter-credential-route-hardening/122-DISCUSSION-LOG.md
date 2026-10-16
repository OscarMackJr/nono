# Phase 122: Discussion Log

> **Audit trail only.** Do not use as input to planning, research, or execution agents.
> Decisions are captured in 122-CONTEXT.md; this log preserves the alternatives considered.

**Date:** 2026-10-15
**Phase:** 122-network-filter-credential-route-hardening
**Areas discussed:** Name normalization failures, host:port deny syntax, NETH-05 absorb set, Dependency bar

---

## Name normalization failures

| Question | Options presented | Selected |
|---|---|---|
| Un-normalizable request host | Deny (rec.) / Fall back to raw lowercase match | Deny |
| Malformed allow/deny entry at load | Fatal load error (rec.) / Warn and drop / Fatal for deny, warn for allow | Fatal load error |
| Where the normalizer lives | Core nono net_filter (rec.) / nono-proxy only | Core nono net_filter |
| Trailing-dot / punycode variants | Normalize then match (rec.) / Reject any non-canonical form | Normalize then match |
| Allowed name fails to resolve or resolves to zero addresses | Deny with resolution-failed reason (rec.) / Keep current behavior | Deny |
| Pre-DNS ordering in allow-all mode | Yes, always (rec.) / Only with an allowlist | Yes, always |

## host:port deny syntax

| Question | Options presented | Selected |
|---|---|---|
| Supported forms | Exact + `*.domain:port` + `[v6]:port` (rec.) / Exact only / Also port ranges | Exact + wildcard + v6 |
| `host:port` in allow lists | Deny lists only (rec.) / Both | Deny lists only |
| Precedence | Any matching deny wins (rec.) / Most-specific wins | Any matching deny wins |

## NETH-05 absorb set

| Question | Options presented | Selected |
|---|---|---|
| #1428 rate limiting | Absorb adapted (rec.) / Defer | Absorb adapted |
| #1789 declarative credentials | Absorb from verified sources only (rec.) / Absorb as upstream / Defer | Verified sources only |
| #1392 / #1497 rollout | Hard error now (rec.) / Warn then error | Hard error now |
| #1606 | Researcher decides from code read (rec.) / Skip | Researcher decides |

Not asked: #1913, #1976, #1682/#1766 and #1686 default to ABSORB after a confirming read (D-18).

## Dependency bar

| Question | Options presented | Selected |
|---|---|---|
| sigstore "keeps attestation format" | Old bundles verify + new round-trip (rec.) / New round-trip only | Old + new |
| `cargo audit` ignores | Only with operator sign-off (rec.) / Never | Operator sign-off |
| Ordering | `cargo update` first, sigstore last and alone (rec.) / Both at end | Update first, sigstore last |

## Claude's Discretion
- The recording-resolver test seam shape; message wording; plan split and waves.

## Deferred Ideas
- Child-side DNS channel (quick 261015-v4e F7), port-scoped allow entries, port ranges in hostname deny entries.
