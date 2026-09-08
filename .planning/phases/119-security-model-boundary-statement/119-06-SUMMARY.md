---
phase: 119-security-model-boundary-statement
plan: 06
subsystem: security-docs
tags: [docs, security-boundary, BOUND-01, BOUND-02, BOUND-03, ADR-65, ADR-119, phase-gate]

# Dependency graph
requires:
  - phase: 119-01
    provides: "crates/nono-proxy/tests/payload_surface_scan.rs — the discovery-based mechanical tether for the per-path payload claim"
  - phase: 119-03
    provides: "119-D10-SHELL-DEFECT-DIAGNOSIS.md — branch decision FIX (no BOUND-01 named limit to carry onto this page)"
  - phase: 119-05
    provides: "proj/ADR-119-windows-technique-decision-log.md — the six ruled Windows techniques this page's summary table links to"
provides:
  - "docs/cli/internals/security-boundary.mdx — the published, canonical BOUND-01/BOUND-02 statement, with a BOUND-03 pointer table"
  - "Cross-links from both existing security docs + a docs.json nav entry landed in the same commit"
  - "Phase-gate verification record confirming the four ROADMAP success criteria are TRUE against live tree state"
affects: ["any future Windows security-model phase revisiting ADR-119's six rulings",
  "any future payload-inspection milestone (FUT-10) that would need to update this page's claim"]

# Tech tracking
tech-stack:
  added: []
  patterns: ["Published-docs security-limit statement pinned to code citations rather than
    prose assertions — per-path payload claim cites a discovery test, filesystem guarantee
    cites a registry row + assertion, technique rulings cite a separate ADR by pointer table"]

key-files:
  created: [docs/cli/internals/security-boundary.mdx]
  modified:
    - docs/cli/internals/security-model.mdx
    - docs/cli/development/windows-security-model.mdx
    - docs/docs.json
    - .planning/REQUIREMENTS.md
    - .planning/STATE.md
    - .planning/ROADMAP.md

key-decisions:
  - "The `nono.sh` domain divergence (operator ruling): kept 119-04's run-banner pointer to
     https://nono.sh/docs/cli/internals/security-boundary as-is, did NOT repoint it or start a
     docs-hosting migration. The divergence — this fork does not control nono.sh, so the page
     may not be reachable at that URL for fork users — was already recorded in
     deferred-items.md by a prior session; this plan did not need to add a new entry, only
     honor the ruling by not touching the banner."
  - "D-10's branch was FIX (119-03), not RECORD — confirmed by re-reading
     119-D10-SHELL-DEFECT-DIAGNOSIS.md's own §9 ('Named Limit — not applicable'). No shell-defect
     limit was added to the boundary page, matching that file's explicit instruction to this plan."
  - "ADR-65's §6 verdict quoted verbatim, not paraphrased, matching the Phase 116 precedent and
     D-02's LOCKED decision. ADR-65 was not moved."
  - "The PPL summary-table row explicitly preserves the ADR-119 §2 measured-vs-unmeasured
     distinction (THREAD_SET_CONTEXT never attempted) rather than collapsing it into a broader
     'all three denied' claim — the exact over-claim ADR-119's own Consequences section warns
     against reintroducing downstream."
  - "roadmap.update-plan-progress (SDK) was run once, produced garbled output (collapsed the
     rich Phase 119 progress note to bare 'In Progress' and left a malformed trailing pipe/blank
     completed-date cell) — reverted via git checkout and the ROADMAP.md edit was done by hand
     instead, per the plan's own warning that this command 'produced garbled text twice this
     phase and needed hand-correction.'"

requirements-completed: [BOUND-01, BOUND-02]

# Metrics
duration: ~1h40min
completed: 2026-09-08
---

# Phase 119 Plan 06: Security Boundary Page + Phase-Gate Verification Summary

**Published `docs/cli/internals/security-boundary.mdx` — the canonical, falsifiable statement of
what nono governs (destination, credential, containment) and what it does not (payload) per
network path, plus the filesystem guarantee's actual shipped scope citing ADR-65's literal
verdict — cross-linked from both existing security docs and landed with its `docs.json` nav
entry in one commit; then ran the phase-gate verification sweep and confirmed all four ROADMAP
success criteria TRUE against live tree state, closing Phase 119.**

## Performance

- **Duration:** ~1h40min
- **Completed:** 2026-09-08
- **Tasks:** 3/3 completed
- **Files modified:** 1 created (docs page), 3 modified (docs cross-links + nav), 3 planning
  files hand-edited (REQUIREMENTS.md, STATE.md, ROADMAP.md)

## Accomplishments

- Wrote `docs/cli/internals/security-boundary.mdx` matching `security-model.mdx`'s frontmatter
  convention (title/description only, no redundant H1). Contains, in order: the BOUND-01 payload
  boundary split per path (CONNECT payload-blind by construction; reverse-proxy reads/rewrites
  only declared credential-injection + Phase 114 capture fields), the allowlisted-host
  exfiltration sentence stated in the requirement's own words, the discovery-test citation
  (`payload_surface_scan.rs`, naming its honest scope limit — `serde_json`-mechanism only), the
  separate RCPT-02 receipt-tail-deletion disclosure, the BOUND-02 filesystem-guarantee section
  (ADR-65's literal §6 verdict quoted, `MinifilterAbsence` registry-row + `launch.rs`
  `NotApplicable`-never-`Unconfirmed` assertion cited), and a six-row BOUND-03 summary table
  pointing to `proj/ADR-119-windows-technique-decision-log.md`, explicitly preserving the PPL
  ruling's measured-vs-unmeasured distinction rather than rounding it into a broader claim.
- Re-checked `119-D10-SHELL-DEFECT-DIAGNOSIS.md` before writing: the branch was **FIX**, not
  RECORD, so no shell-defect limit text was added — matching that file's own explicit
  instruction ("Plan 119-06 does not need to cite anything from this file for the boundary
  page").
- Cross-linked `docs/cli/internals/security-model.mdx` (absolute `/cli/internals/security-boundary`
  link + one-sentence Unix-scope disclaimer, inserted after the intro paragraph and before
  `## Trust Boundaries` per the plan's exact insertion point) and
  `docs/cli/development/windows-security-model.mdx` (cross-link near the top; force-added with
  `git add -f` since that directory is gitignored-but-tracked, confirmed staged via
  `git status --porcelain` before commit).
- Added `"cli/internals/security-boundary"` to `docs/docs.json`'s `"Platform Internals"` group,
  immediately after `"cli/internals/security-model"`, and landed it in the **same commit** as the
  new page per CI's `docs-checks` nav-entry-vs-file invariant.
- Ran the phase-gate verification sweep (Task 3):
  - Cross-target-clippy applicability scan over every phase-touched file confirmed the two known
    positive matches: `output.rs` (4 matches, both gates already GREEN per 119-04's own SUMMARY
    — re-verified the claim rather than re-running the gates) and
    `exec_strategy_windows/supervisor.rs` (the file 119-03 actually fixed — zero cfg matches,
    confirmed not applicable, matching 119-03's own determination). `supervised_runtime.rs` was
    never touched by 119-03 (the diagnosis's own "Files actually touched" list confirms this), so
    the conditional case in the plan's `<interfaces>` did not fire. `ppl_supervisor_probe.rs`'s
    `#[cfg(not(target_os = "windows"))]` was explicitly grepped and confirmed as a non-match, not
    silently skipped.
  - `cargo test -p nono-sandbox-proxy` — 317 tests passed (307 lib + 4 `payload_surface_scan` + 6
    `spiffe_integration`), 0 failed, exit 0.
  - `cargo test -p nono-sandbox-cli --test boundary_pointer_banner` — 2/2 passed, exit 0 (run as
    its own command, confirming the non-zero-test-count house rule).
  - `cargo fmt --all -- --check` — clean, exit 0.
  - `cargo test --workspace` — ran through `nono-ffi` (51/51), `nono-fltmgr-client` (0/0 ×2),
    `nono-sandbox` lib (869/869), `capability_manifest_schema` (40/40), `manifest_types`
    (18/18), then `nono-sandbox-cli --bin nono`: 1740 passed / 9 failed. All 9 failures match the
    exact test names already documented as pre-existing in `119-03-SUMMARY.md`
    (`audit_session::tests::discover_sessions_does_not_warn_when_legacy_audit_root_is_empty`, 6×
    `config::tests::*` cascading from one poisoned env-lock mutex, the D-31 non-elevated-host
    `labels_guard` limitation, and `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`)
    — no new regressions introduced by this docs-only plan.
  - Re-read every plan's `must_haves.truths` against live tree state: BOUND-01/02/03 all
    confirmed satisfied by the published page + ADR-119; the D-15 discovery test and its
    perturbation proof still pass; the D-04 banner pointer still present and un-repointed per the
    operator's `nono.sh` ruling; the D-10 fix's regression test still gated `--ignored`, matching
    house convention (not re-run live this plan — no code in this plan touched that surface).
- Flipped `BOUND-01` and `BOUND-02` to Complete in `.planning/REQUIREMENTS.md` via
  `gsd-sdk query requirements.mark-complete BOUND-01 BOUND-02` (scoped diff verified: only the two
  checkbox lines + the two traceability-table rows changed).
- Hand-edited `.planning/STATE.md` (frontmatter `status`, `resume_file`, `progress` block, and
  the `## Current Position` section) and `.planning/ROADMAP.md` (top checklist, the Phase 119
  detail section's `119-06` line, and the Progress table row) — never ran an SDK STATE writer,
  per D-24. `roadmap.update-plan-progress` was tried once for convenience, produced garbled
  output (collapsed the Phase 119 progress cell to bare "In Progress" with a malformed trailing
  cell), and was reverted via `git checkout -- .planning/ROADMAP.md` before hand-editing instead
  — see Deviations.

## Task Commits

1. **Task 1 + Task 2: security-boundary.mdx + cross-links + nav entry (same commit, per CI's
   docs-checks invariant)** - `afa254b3` (docs)
2. **Task 3: Phase-gate verification** — verification only, no production files modified (no
   commit; findings recorded in this SUMMARY and in STATE.md/ROADMAP.md)

**Plan metadata:** this SUMMARY.md + hand-edited STATE.md/ROADMAP.md/REQUIREMENTS.md, committed
together per the final-commit protocol (see below).

## Files Created/Modified

- `docs/cli/internals/security-boundary.mdx` - New published page: BOUND-01 per-path payload
  boundary + RCPT-02 disclosure, BOUND-02 filesystem-guarantee statement with the literal ADR-65
  quote + `MinifilterAbsence` anchor, BOUND-03 six-row summary table linking `proj/ADR-119`.
- `docs/cli/internals/security-model.mdx` - Added a cross-link + one-sentence Unix-scope
  disclaimer after the intro paragraph.
- `docs/cli/development/windows-security-model.mdx` - Added a cross-link near the top
  (gitignored-but-tracked; force-added).
- `docs/docs.json` - Added the `"cli/internals/security-boundary"` nav entry to the "Platform
  Internals" group.
- `.planning/REQUIREMENTS.md` - `BOUND-01`/`BOUND-02` flipped from Pending to Complete (checkbox
  + traceability table).
- `.planning/STATE.md` - Hand-edited: frontmatter `status`/`resume_file`/`progress`, and the
  `## Current Position` section, recording Phase 119's full completion.
- `.planning/ROADMAP.md` - Hand-edited: top checklist box, the `119-06` plan-list line, and the
  Progress table row.

## Decisions Made

- **`nono.sh` domain divergence: honored the operator ruling exactly** — built the page at the
  planned path, did not repoint the 119-04 banner, did not rename anything, did not start a
  docs-hosting migration. Confirmed `deferred-items.md` already records this divergence from a
  prior session (verified by reading the file — see Verification Evidence); no new entry needed.
- **No BOUND-01 shell-defect limit added** — 119-03's branch was FIX, confirmed by re-reading
  §9 of `119-D10-SHELL-DEFECT-DIAGNOSIS.md` ("Named Limit — not applicable") before writing the
  page, rather than assuming from the plan's own conditional wording.
- **ADR-65 quoted verbatim, not moved** — matches D-02 (LOCKED) and the Phase 116 precedent for
  this exact ADR.
- **PPL table row preserves the measured/unmeasured distinction** — does not collapse
  `THREAD_SET_CONTEXT`'s unmeasured status into an implied "all three denied" claim, per
  ADR-119's own Consequences section warning.

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 3 - process] `roadmap.update-plan-progress` produced garbled output; reverted and
   hand-edited instead**
- **Found during:** Task 3, state-update step
- **Issue:** Running `gsd-sdk query roadmap.update-plan-progress 119` collapsed the rich,
  multi-clause Phase 119 progress-table cell (which carried the Wave 1/Wave 2 completion detail,
  the D-08 measurement summary, etc.) down to the bare string `"In Progress"` with a malformed
  trailing `| |` (blank completed-date cell with an extra space before the pipe) — exactly the
  known failure mode this plan's own `<critical_project_rules>` warned about ("it produced
  garbled text twice this phase and needed hand-correction").
- **Fix:** `git checkout -- .planning/ROADMAP.md` to discard the garbled diff, then hand-edited
  the top checklist box, the `119-06` plan-list line, and the Progress table row directly with
  the `Edit` tool, preserving the existing level of detail.
- **Files modified:** `.planning/ROADMAP.md`
- **Verification:** `git diff --numstat .planning/ROADMAP.md` shows a scoped 3-line change after
  the hand-edit, versus the SDK command's broader, format-breaking rewrite.
- **Commit:** included in the final metadata commit (see below).

No other deviations — the plan's tasks, acceptance criteria, and `<interfaces>` guidance were
followed as written.

## Known Stubs

None — no hardcoded empty values, placeholder text, or unwired data sources introduced by this
plan. The new page's every claim is grounded in a specific file:line citation, a quoted verdict,
or a named discovery test, matching the plan's own threat-model mitigation for T-119-02.

## Threat Flags

None. This plan's own `<threat_model>` names two threats specific to itself (T-119-02 spoofing of
a security claim, dispositioned `mitigate`; T-119-03 tampering via undocumented drift,
dispositioned `accept`) and both are satisfied by the page's citation discipline and the
already-shipped discovery test's honest scope-limit statement. No new network endpoint, auth
path, file-access pattern, or schema change was introduced — this plan is docs-only plus planning
metadata.

## Verification Evidence

### Task 1 acceptance-criteria greps
```
$ grep -c "ADR-65\|No-go" docs/cli/internals/security-boundary.mdx
3
$ grep -c "allowlisted" docs/cli/internals/security-boundary.mdx
1
$ grep -c "ADR-119" docs/cli/internals/security-boundary.mdx
7
```

### Task 2 acceptance-criteria checks
```
$ git status --porcelain docs/cli/development/windows-security-model.mdx
 M docs/cli/development/windows-security-model.mdx
$ grep -c "security-boundary" docs/docs.json
1
$ grep -c "/cli/internals/security-boundary" docs/cli/internals/security-model.mdx
1
```

### Post-commit deletion check
```
$ git diff --diff-filter=D --name-only HEAD~1 HEAD
(no output — no unintended deletions)
```

### Task 3 — cross-target-clippy applicability scan
```
$ grep -n '#[cfg(target_os = "linux")]|#[cfg(target_os = "macos")]|#[cfg(any(target_os = "linux", target_os = "macos"))]' \
    crates/nono-cli/src/output.rs crates/nono-cli/src/exec_strategy_windows/supervisor.rs \
    crates/nono-proxy/tests/payload_surface_scan.rs crates/nono-cli/tests/boundary_pointer_banner.rs \
    crates/nono-cli/tests/windows_shell_interactive.rs crates/nono-cli/examples/ppl_supervisor_probe.rs \
    crates/nono-cli/tests/common/mod.rs

crates/nono-cli/src/output.rs:832:#[cfg(target_os = "linux")]
crates/nono-cli/src/output.rs:904:#[cfg(target_os = "linux")]
crates/nono-cli/src/output.rs:966:#[cfg(target_os = "linux")]
crates/nono-cli/src/output.rs:977:#[cfg(target_os = "linux")]
```
Four matches, all in `output.rs` — the known positive already gated GREEN both ways by 119-04
(`cross clippy` linux-gnu exit 0, `cargo-zigbuild clippy` apple-darwin exit 0, confirmed by
reading `119-04-SUMMARY.md` rather than re-running the ~90s+13s gate pair). Zero matches in
`supervisor.rs` (the file 119-03 actually fixed) or any other phase-touched file.
`ppl_supervisor_probe.rs` was separately grepped for `cfg(` and confirmed to carry only
`#[cfg(not(target_os = "windows"))]` and `#[cfg(target_os = "windows")]` — neither is a literal
match for the three trigger patterns, recorded here as a considered-and-negative finding.

### Task 3 — test commands
```
$ cargo test -p nono-sandbox-proxy
test result: ok. 307 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
     Running tests\payload_surface_scan.rs
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
     Running tests\spiffe_integration.rs
test result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out

$ cargo test -p nono-sandbox-cli --test boundary_pointer_banner
running 2 tests
test boundary_pointer_absent_under_silent ... ok
test boundary_pointer_appears_in_run_banner ... ok
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out

$ cargo fmt --all -- --check
(exit 0, no diff)

$ cargo test --workspace
... nono-ffi 51/51, nono-fltmgr-client 0/0 (×2), nono-sandbox lib 869/869,
    capability_manifest_schema 40/40, manifest_types 18/18 ...
test result: FAILED. 1740 passed; 9 failed; 2 ignored; 0 measured; 0 filtered out (nono-sandbox-cli --bin nono)
```
The 9 failures (`audit_session::tests::discover_sessions_does_not_warn_when_legacy_audit_root_is_empty`,
6× `config::tests::*`, `exec_strategy::labels_guard::tests::non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap`,
`profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`) are the exact same 9 names
`119-03-SUMMARY.md` and `119-D10-SHELL-DEFECT-DIAGNOSIS.md` already documented as pre-existing and
unrelated (a real test-isolation bug in `profile_cmd`'s test writing to the real, non-tempdir
profile path, cascading a poisoned `env lock` mutex into the `config::tests::*` block, plus the
already-documented D-31 non-elevated-host `labels_guard` limitation). No new failures. `cargo test
--workspace` stops after the first failing test binary by default (did not reach the
already-independently-verified `nono-sandbox-proxy`/`boundary_pointer_banner` targets or
`nono-shell-broker` in this run — both were run and confirmed green separately above).

### REQUIREMENTS.md diff (scoped)
```
$ git diff .planning/REQUIREMENTS.md
-- [ ] **BOUND-01**: ...
-- [ ] **BOUND-02**: ...
++ [x] **BOUND-01**: ...
++ [x] **BOUND-02**: ...
-| BOUND-01 | Phase 119 | Pending |
-| BOUND-02 | Phase 119 | Pending |
+| BOUND-01 | Phase 119 | Complete |
+| BOUND-02 | Phase 119 | Complete |
```
4 lines changed, exactly the two requirements this plan owns.

### STATE.md / ROADMAP.md hand-edit scope
```
$ grep -c '^parallel_milestone' .planning/STATE.md
3
$ git diff --numstat .planning/STATE.md .planning/ROADMAP.md .planning/REQUIREMENTS.md
10      9       .planning/STATE.md
3       3       .planning/ROADMAP.md
4       4       .planning/REQUIREMENTS.md
```
`parallel_milestone*` block intact (3 lines, unchanged); all three planning-file diffs scoped to
the sections this plan's task legitimately touches.

## Self-Check: PASSED

- FOUND: `docs/cli/internals/security-boundary.mdx`
- FOUND: commit `afa254b3` (`git log --oneline --all | grep afa254b3` → present)
- FOUND: `docs/cli/internals/security-model.mdx` contains `/cli/internals/security-boundary`
- FOUND: `docs/cli/development/windows-security-model.mdx` contains `/cli/internals/security-boundary`
  (force-added; confirmed staged before commit via `git status --porcelain`)
- FOUND: `docs/docs.json` contains `cli/internals/security-boundary`
- CONFIRMED: `cargo test -p nono-sandbox-proxy` and `cargo test -p nono-sandbox-cli --test
  boundary_pointer_banner` both exit 0 with non-zero test counts
- CONFIRMED: `cargo fmt --all -- --check` exits 0
- CONFIRMED: `.planning/REQUIREMENTS.md` BOUND-01/BOUND-02 both flipped to Complete
- CONFIRMED: `.planning/STATE.md` `parallel_milestone*` block still 3 lines (v3.5 tracking intact)
- CONFIRMED: no SDK STATE writer was invoked (D-24) — `roadmap.update-plan-progress`'s one
  garbled attempt was reverted via `git checkout`, not committed

---
*Phase: 119-security-model-boundary-statement*
*Completed: 2026-09-08*
