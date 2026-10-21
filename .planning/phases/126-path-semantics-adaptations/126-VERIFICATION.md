---
phase: 126-path-semantics-adaptations
verified: 2026-10-21T00:00:00Z
status: human_needed
score: 2/2 roadmap criteria verified in code (SC1 with one accepted-risk caveat); 3/3 requirements accounted for
overrides_applied: 0
human_verification:
  - test: "HUMAN-UAT rows 1-3 (overlap refusal on direct, BrokerLaunch PTY, BrokerLaunchNoPty)"
    expected: "Launch refused before child starts; conflict named"
    why_human: "Needs a real PowerShell console; broker fails GLE=87 under git-bash"
  - test: "HUMAN-UAT rows 4-5, 9 (nono agent launch: overlap refusal, workspace cwd/env, non-UTF-8 argv refusal)"
    expected: "As listed in 126-HUMAN-UAT.md"
    why_human: "Needs admin service plus non-elevated daemon"
  - test: "HUMAN-UAT rows 6, 8 (surrogate argv reaches native child; PWD/=C: rewrite from git-bash parent)"
    expected: "As listed in 126-HUMAN-UAT.md"
    why_human: "Live process spawn"
  - test: "HUMAN-UAT row 7 (D-23 AppContainer read-deny probe)"
    expected: "Records which arms deny; input to wording follow-up"
    why_human: "Live; informational"
  - test: "Operator decision on deferred WR-06 (UNC loopback aliases such as \\\\localhost\\C$\\... of a local denied folder)"
    expected: "Either accept as residual, or refuse loopback/all UNC grants"
    why_human: "Policy decision; needs live check of whether an ACL/label grant on the alias lands on the real directory"
  - test: "Sign-off on the review-fix logic-rule changes (CR-01, CR-02, CR-03, WR-03 flagged 'requires human verification')"
    expected: "Operator accepts the widened overlap and comparison semantics"
    why_human: "Classification-rule changes"
---

# Phase 126: Path-Semantics Adaptations Verification Report

**Phase Goal:** Profile path features behave correctly under Windows path rules.
**Status:** human_needed (no code gaps found; live and policy items remain)
**Re-verification:** No, initial verification (at HEAD 6295ec31, including fix commits 96653dee..3d551268)

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| SC1 | A glob deny cannot be evaded by case, 8.3 short names, ADS, `\\?\`, or junction hops | VERIFIED, with caveat on WR-06 | See breakdown below |
| SC2 | The #2019 spike returns yes/no, with a failing test if yes | VERIFIED | `126-SPIKE-2019.md` answers per platform: Windows YES, Linux YES (before fix), macOS NO. The fix and RED/GREEN test `policy::tests::file_grant_inside_denied_dir_is_refused` exist. `policy::tests` ran 172 passed. No `#[ignore]`d carry (D-07). |

### SC1 breakdown

- **Case, `\\?\` verbatim, mixed separators, `..`:** all deny-matching sites go through `nono::paths_start_with` and `nono::paths_eq`. `normalize_verbatim` folds ASCII case, strips the verbatim prefix and resolves `..` lexically (WR-03 fix). The sites are `deny_model.rs` lines 192, 230-233 and 271-274, 343. `nono-sandbox --lib path::` ran 27 passed. The class-agreement test `deny_matching_sites_agree_on_windows_spellings` is in the passing `deny_model` and `policy` runs.
- **8.3 short names:** a literal 8.3 segment in a deny pattern is rejected at load, and the validator is now also applied to `--config` manifests (WR-01). Grants are canonicalized, which expands 8.3 names. `profile::tests::path_pattern` ran 12 passed.
- **ADS, drive-relative and device/NT namespace forms:** rejected at profile load (D-09). Glob metacharacters `? [ ] { }` are rejected on every deny source. Allow-side globs are rejected in every allow field, including `policy.add_allow_*` (WR-02).
- **Junction hops:** `validate_deny_overlaps` walks `nono::path::collect_link_hops` per hop (`deny_model.rs:312`), with a cap of 40 that fails closed. The link-hop cap tests (accepts 40, rejects 41) pass.
- **Glob roots:** `GlobDenyRoot::may_match_under_dir` is conservative and fails closed on unparseable patterns and non-UTF-8 candidates (CR-02, WR-07).
- **Every launch path:** `ValidatedCaps` is a typestate. It is minted in `sandbox_prepare.rs:510,822` and in `agent_daemon/mod.rs:353`. The manifest deny (F-1) and the daemon resolver (F-2) are covered. `validated_caps` ran 5 passed.
- **Caveat:** the mechanism is refuse-to-start on grant/deny overlap (D-01). No kernel deny is installed on Windows (see `126-D04-FINDING.md`). SC1 therefore holds at the grant-overlap check, which is the design the operator chose.

## WR-06 evaluation (deferred), explicit answer

A UNC loopback alias of a local denied folder (`\\localhost\C$\...`, `\\?\UNC\localhost\C$\...`) is NOT normalized to the local drive path by `normalize_verbatim`. A grant spelled that way would not be seen as overlapping a deny on `C:\...`. So SC1's `\\?\` clause holds for `\\?\C:\...` and `\\?\UNC\server\share` spellings of the same path, but NOT for a UNC alias of a local folder.

I rate this a **WARNING, not a BLOCKER**. Reasons:
- The roadmap SC names `\\?\` verbatim spellings, and those are handled.
- It needs the admin share (`C$`) or an explicit local share, and a grant over a UNC path.
- It is unverified whether an ACL/label grant on the alias reaches the real directory.

It is a real residual evasion path for "cannot be evaded", so it is routed to the operator (human_verification item 5). If the operator wants SC1 stated without exception, WR-06 must be closed by refusing loopback/UNC grants.

Other deferred items:
- WR-04 (an unpaired surrogate in a `\\?\` path compares unequal to the raw spelling) is a narrow, non-adversarial corner and does not defeat SC1.
- WR-08 is pre-existing, outside the phase diff, and concerns supervisor-brokered handles. It is a parity-contract note and does not defeat SC1.
- IN-03 to IN-05 and IN-07 are Info only.

## Requirements Coverage

| Requirement | Source plans | Status | Evidence |
|-------------|--------------|--------|----------|
| WPATH-01 (glob deny not evadable) | 01, 02, 03, 04, 05, 08, 10 | SATISFIED in code (WR-06 caveat) | See SC1 |
| WPATH-02 (reparse chains, `OsString` argv, PWD/cwd) | 01, 06, 07, 08, 09, 10 | SATISFIED in code; live rows 5, 6, 8, 9 open | `child_env` ran 15 passed. `agent_cli` ran 15 passed (non-UTF-8 argv refused). Lossless argv covered by the 126-06 tests. Link-hop cap tests pass. |
| WPATH-03 (#2019 spike) | 03, 04, 05, 08, 09, 10 | SATISFIED | `126-SPIKE-2019.md`, RED/GREEN test. |

All three IDs appear in the PLAN frontmatter and in `REQUIREMENTS.md` (lines 267-269). No orphaned IDs. The REQUIREMENTS checkboxes are still `[ ]` and the table says Pending. The orchestrator owns that update.

## Behavioral Spot-Checks (run by me)

| Command | Result |
|---------|--------|
| `cargo test -p nono-sandbox-cli --test deny_overlap_run` | 4 passed |
| `cargo test -p nono-sandbox --lib path::` | 27 passed |
| `cargo test -p nono-sandbox-cli --bin nono` with filters `deny_model` / `validated_caps` / `child_env` / `policy::tests` / `profile::tests::path_pattern` / `agent_cli` | 28 / 5 / 15 / 172 / 12 / 15 passed, 0 failed (each ran at least 1 test) |

I did not run the full `--bin nono` sweep. The fix report records 2229 passed and 11 failed: the 9 known baseline failures plus 2 broker tests that are environmental (the broker exe is missing from the fresh worktree). I did not re-run Linux or macOS cross gates; those results are claimed in 126-REVIEW-FIX.md only.

## Anti-Patterns

I did not scan for TBD/FIXME/XXX markers or other anti-patterns in the phase files; this was not covered. One known item: the `cross clippy --all-targets` dead-code failure in `boundary_pointer_banner.rs` is pre-existing (phase 119).

## Human Verification Required

See frontmatter. The existing `126-HUMAN-UAT.md` rows 1-9 are all open and are referenced rather than duplicated. Two additions: the WR-06 operator decision, and operator sign-off on the CR-01/02/03 and WR-03 rule changes. The concurrent round-2 review (`126-REVIEW-ROUND2.md`) was not consulted.

## Gaps Summary

No blocking code gaps. Both roadmap criteria are met by the code at HEAD, with tests passing. The status is `human_needed` because of the nine open live UAT rows and the WR-06 UNC-alias residual.

_Verified: 2026-10-21_
_Verifier: Claude (gsd-verifier)_
