# Phase 121: Proxy Path-Policy + Pack-Trust Fail-Closed - Discussion Log

> **Audit trail only.** Do not use as input to planning, research, or execution agents.
> Decisions are captured in CONTEXT.md. This log keeps the alternatives that were considered.

**Date:** 2026-10-15
**Phase:** 121-proxy-path-policy-pack-trust-fail-closed
**Areas discussed:** GHSA-6542 fix breadth, Regression suite shape, Follow-up triage, Disclosure hygiene

---

## GHSA-6542 fix breadth

| Option | Description | Selected |
|--------|-------------|----------|
| Fix the whole skip-class | Upstream port + coverage invariant (every lockfile artifact has a signer-verified entry) + same-file binding of the hash and signer checks | ✓ |
| Exact upstream port only | Siblings recorded as findings for Phase 123 | |
| Port now, siblings in a separate 121 plan | Same coverage, split into commits | |

| Extra bundle entry not in lockfile | Selected |
|---|---|
| Reject | ✓ |
| Verify, then ignore | |
| You decide | |

| Error shape | Selected |
|---|---|
| Upstream text, `PackageVerification` variant | ✓ |
| Byte-exact upstream (`PackageInstall`) | |
| You decide | |

## Regression suite shape

| Question | Options | Selected |
|---|---|---|
| Structure | Shared corpus run against both evaluators / separate suites / corpus + proptest | Shared corpus, both evaluators |
| Location | In-crate module in config.rs / tests/ integration file / you decide | In-crate module |
| WR-04 oracle | Literal verdicts / rewritten oracle / both | Literal verdicts |
| Proof of teeth | Perturbation per fix / pre-fix commit run / both | Perturbation per fix |

## Follow-up triage

| Item | Options | Selected |
|---|---|---|
| WR-03 | Fix at load time / disposition / move to 122 | Fix at load time |
| WR-05 + I-4 timing | Deterministic signals / widen windows / disposition | Deterministic signals |
| I-3 IPv6 vacuous pass | Fail unless opted out / #[ignore] / document | Fail unless opted out |
| WR-C + WR-D | Close both / close C only / disposition both | Close both |

## Disclosure hygiene

| Question | Options | Selected |
|---|---|---|
| Wording | Neutral, fork-only / full detail / docs local-only | Neutral, fork-only |
| Scrub existing hold lines | No, wait / yes in 121 / decide later | No, wait for upstream |
| Advisory status gate | Read-only check in verification / no | Read-only check |

## Wrap-up

The 12-commit table (UPSEC-03) was not discussed. Its dispositions were already locked in Section 7, so the user went straight to writing the context.

## Claude's Discretion

- Corpus row format, helper names, the accept-count mechanism, plan split and wave layout.

## Deferred Ideas

- Scrubbing the push-hold lines (wait for upstream).
- A proptest or url-crate differential layer.
