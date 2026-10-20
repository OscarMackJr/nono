---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
plan: 10
subsystem: verification
tags: [perturbation, evidence, gap-tests, APPR-01, APPR-02, APPR-03, APPR-04]
requires: [125-02, 125-03, 125-04, 125-05, 125-06, 125-07, 125-08, 125-09]
provides:
  - "125-PERTURBATION-EVIDENCE.md: 114 perturbation rows (75 Windows host, 39 Linux container), reconciliation of 106 tests"
  - "5 gap tests closing mutations that no test caught"
key-files:
  created: [.planning/phases/125-supervisor-approval-prompts-diagnostics-on-windows/125-PERTURBATION-EVIDENCE.md]
  modified: [crates/nono-cli/src/query_ext.rs, crates/nono-cli/src/terminal_prompt.rs, crates/nono-cli/src/diagnostic/formatter.rs]
requirements-completed: [APPR-01, APPR-02, APPR-03, APPR-04]
duration: long (cold cross build ~30 min, then cached builds ~6 min each)
completed: 2026-10-20
---

# Phase 125 Plan 10: Perturbation evidence Summary

Every new test from plans 01-09 was seen to fail under a targeted mutation (or is routed to HUMAN-UAT), and the perturbations found five places where a green suite was blind.

## Result

- 114 rows, 13 SURVIVED (reasons and gap tests in the evidence file), 106 tests enumerated and 106 mapped.
- Windows rows ran on the host; Unix rows ran in the Linux container (`cross test`), batched per compile.
- The tree is clean (`git diff --quiet -- crates/` and `git status --porcelain crates/` empty); every mutation was reverted by `git checkout -- <file>`.

## Commits

- 83400e45 test(125): add gap tests for survived perturbations
- 054490e9 test(125): pin verbatim home root normalization in the grant guard
- 01f7a9c6 test(125): cover verbatim parent in the grant guard, drop unprovable test
- (docs commit for the evidence file and this summary follows)

## Gap tests added (test-only commits)

- `query_ext::tests::guard_home_parent_refused_by_home_root_alone`
- `query_ext::tests::guard_drive_root_refused_without_a_root_beneath_it` (Windows)
- `query_ext::tests::guard_verbatim_home_root_normalized_without_protected_roots` (Windows)
- `terminal_prompt::tests::backend_approval_calls_are_confined_to_the_dispatchers` (whole-tree scan)
- `diagnostic::formatter::tests::exit_127_binary_directly_under_filesystem_root_grants_the_file`
- Deleted: `existing_broad_cwd_grant_prints_narrow_message` (green under the mutation it claimed to catch).

## Findings the verifier should read

1. **Class gap in 125-08's scan.** `approvals_route_through_relay_wrapper` reads two files only; a third file with a direct approval call passed. Fixed by the whole-tree test above.
2. **Redundant refusal routes** in the over-broad grant guard hid four mutations (drive root, home chain, verbatim stripping). Each is now isolated by a test that removes the other routes.
3. **Unobserved formatter fallback.** `suggested_flag_for_hint` / `suggested_upgrade_flag_for_existing_capability` in `diagnostic/formatter.rs` is not observed by any footer test (three mutations survived, container rows C45b-C45d). The security guard it delegates to is proven (C45, C45e); the fallback only chooses message text. Left as an open item: remove it or test it.
4. Row 5 perturbs the `FakeConsole` restore seam only; the production `WindowsConsole::drop` and live type-ahead discard are HUMAN-UAT.
5. C39: only the constant-id form of the `unique_request_id` perturbation was run, not the plan's "remove the counter term" form.

## Deviations from Plan

- [Rule 3] Container perturbations were applied in batches (several disjoint mutations per `cross test` compile) instead of one per row, because a cross compile is the cost driver; attribution was kept by choosing selector lists per mutation and by single-mutation re-runs where two mutations could explain one red test (XI, XJ, XK).
- [Rule 1] Mutation C-B4 first hung the container (blocking read on an idle socket pair); the run was killed, the container Cmd inspected before `docker kill`, files restored, and the mutation made non-blocking.
- Plan row 37 (UnixConsole flush `?` -> `let _ =`) has no failure-injection seam and is recorded as covered by row 3.

## Gates (final tree)

Windows `--bin nono`: 2077 passed, exactly the 9 baseline failures; `--lib`: 963 passed; fmt clean; host clippy clean; cross clippy (linux-gnu) and cargo-zigbuild clippy (apple-darwin): only the 3 accepted `boundary_pointer_banner.rs` dead-code errors; no orphaned container.

## Self-Check: PASSED

Evidence file and this summary exist; commits 83400e45, 054490e9, 01f7a9c6 are in `git log`.
