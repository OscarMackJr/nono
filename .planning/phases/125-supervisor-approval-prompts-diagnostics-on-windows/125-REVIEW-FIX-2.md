---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
fixed_at: 2026-10-20T00:00:00Z
review_path: .planning/phases/125-supervisor-approval-prompts-diagnostics-on-windows/125-REVIEW-2.md
iteration: 2
findings_in_scope: 8
fixed: 8
skipped: 0
status: all_fixed
---

# Phase 125: Code Review Fix Report (round 2)

**Scope:** REVIEW-2 CR-01, WR-01..WR-05, IN-01, IN-08. Other Info items (IN-02..07) out of scope.
**Approach:** fixed by class (D-16 shared site), not per finding.

## Site inventory (every grant-suggestion or profile-save site in crates/nono-cli/src)

| # | Site | Platform | Kind | Now routes through |
|---|------|----------|------|--------------------|
| 1 | `query_ext::query_path` (`nono why`, both Denied arms) | all (incl. Windows) | suggestion | `decide_grant` |
| 2 | `query_ext::remediation_grant_decision` / `suggested_flag_for_remediation` | unix | suggestion | `decide_grant` / `decide_existing_grant` |
| 3 | formatter exit-127 binary-directory hint | unix | suggestion | `decide_existing_grant` (dir, then file fallback) |
| 4 | formatter primary guidance + list (`grant_guidance_for_hint`) | unix | suggestion | `decide_grant` |
| 5 | formatter existing-capability upgrade flag (D-26) | unix | suggestion | `decide_existing_grant` |
| 6 | formatter `--allow-cwd` gate | unix | suggestion | `decide_existing_grant` |
| 7 | formatter fix-flags list (`fix_flags_for_codes`) | unix | suggestion | via #2 |
| 8 | `learn.rs` result population (feeds learn text + profile JSON) | linux/macos | suggestion | `grantable_targets` |
| 9 | `learn_windows.rs` result finalisation | windows | suggestion | `grantable_targets` |
| 10 | `profile_save_runtime::add_patch_grant` (only writer of the grants map; 2 callers in `build_run_profile_patch`) | unix | save | `decide_grant` |
| 11 | unix-socket remediation echo, keychain fixed paths, `launch_runtime` / `sandbox_prepare` operator echoes, core `sandbox/windows.rs` hint, `allow_domain_suggestion` | various | exact echo / non-path / own guard | allowlisted in the class test with reasons |

## Choke point (query_ext.rs)

`decide_grant(_with)` (agent-supplied path, widens a missing target to its parent only when acceptable), `decide_existing_grant(_with)` (known-kind target), `grantable_targets` (batch, roots computed once). Result is `GrantDecision::{Grant{flag,target,is_file}, Refused{reason,target}}`; `RefusalReason::{Unresolvable, ProtectedState, SensitiveRoot}` each with its own `describe()`. `GrantDecision::flag_string` is the only path-grant flag formatter. The classifiers (`canonical_for_classification`, `is_over_broad_parent`, `check_target`, `grant_flag`, `production_sensitive_roots`) are private to the module.

- R1: canonicalize once, classify and emit that value (CR-01, IN-01).
- R2: a surviving `..` yields `Refused(Unresolvable)`; no grant, no suggestion.
- R3: sensitive-root refusal applies to existing and missing targets on every platform (WR-02).
- R4: "protected nono state" only for a protected-root overlap; a sensitive root that merely contains a protected root (`~/.config`) is `SensitiveRoot` with the D-26 narrow message (WR-01).
- Unresolved roots fail closed for every target (previously exact-path files were still emitted).

## Per-finding outcome

| Finding | Status | Commit | RED evidence (perturbation of the fix; new tests do not compile on the old API) |
|---|---|---|---|
| CR-01 raw symlink-bearing grant saved | fixed | e6203676 | `decision_emits_canonical_value_for_existing_target` RED when the existing branch emits the raw path; unix `symlink_spelling_is_never_emitted`, `saved_grant_is_canonical_not_the_symlink_spelling` assert the canonical key |
| WR-01 sensitive roots mislabelled protected | fixed | e6203676 | `refusal_reasons_are_distinct_and_truthful` RED when SensitiveRoot returns ProtectedState; formatter `sensitive_root_denial_uses_narrow_message_not_protected_notice` |
| WR-02 `nono why` still suggests `--write ...\AppData\Roaming` | fixed | e6203676 | `query_path_on_existing_sensitive_root_suggests_no_flag` RED when the existing-dir refusal is skipped (runs on the Windows host) |
| IN-01 `..` branch still saved raw | fixed | e6203676 | `surviving_parent_dir_emits_no_grant`, `unresolvable_parent_dir_is_refused_not_saved` (unix) |
| IN-08 vacuous skips | fixed | e6203676 | the two skip-on-absent tests now inject HOME/XDG_CONFIG_HOME under a temp dir and assert the precondition; no `return` path left |
| WR-03 grant flag voids an unenforced deny | fixed | 2e702a76 | `unenforced_deny_on_ungranted_path_suggests_nothing` RED when `suggested_flag = None` is removed |
| WR-04 note spliced into `reason` | fixed | 2e702a76 | `unenforced_deny_json_keeps_reason_code_stable` (asserts `reason == "granted_path"`, `note` field present, absent when no caveat) RED when the note is appended to `reason` |
| WR-05 UTF-8 `WriteFile` to CONOUT$ | fixed | 215c801e | `non_ascii_prompt_reaches_the_console_as_utf16` (BMP, CJK, surrogate pair, partial writes 1/2/3/5) RED when the text is sent as bytes; `zero_progress_console_write_is_an_error` |

Logic-class fixes (R1..R4, WR-03) are marked requires human verification of the wording only; behaviour is covered by the tests above.

## Class test and perturbation proof

`query_ext::tests::grant_sites_route_through_choke_point` replaces `suggestion_sites_are_guarded` (its scan is now a helper inside it). It walks the source tree and asserts: (1) every production line formatting a grant flag is allowlisted with a reason, and the single formatter site carries its guard; (2) each site file contains its choke-point call (table `CHOKE_POINT_USERS`); (3) no file outside `query_ext.rs` mentions a classification primitive (`CHOKE_POINT_PRIVATES`); (4) the profile-save grants map is written only inside `add_patch_grant`, after the decision, keyed by the decision's `target`.

Perturbations, each made at ONE site and restored afterwards:

| Perturbation | Result |
|---|---|
| P1 formatter: add a raw `nono run --read {parent}` line | RED: unlisted grant-flag suggestion site |
| P2 profile-save: `grants.insert(path.to_path_buf(), ...)` (raw key) | RED: `add_patch_grant records the raw agent path` (the first version of this assertion missed the multi-line call; strengthened to a whitespace-insensitive check and re-proven RED) |
| P3 learn.rs: bypass `grantable_targets` | RED: missing choke-point call |
| P4 formatter: call private `is_over_broad_parent` | RED: bypasses the choke point |

## Gate tails (final tree, after the three fix commits)

- `cargo test -p nono-sandbox-cli --bin nono` (Windows): 2101 passed, 9 failed = the exact baseline (audit_session x1, config x6, labels_guard x1, profile_cmd::test_init_allowed_when_pack_has_same_short_name).
- `cargo fmt --all -- --check`: clean.
- host `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: clean.
- `cross clippy --workspace --all-targets --target x86_64-unknown-linux-gnu ...`: only the 3 accepted `boundary_pointer_banner.rs` dead-code errors. Because those abort the run, the bin was also linted alone (`--bin nono` and `--bin nono --profile test`): clean.
- `cargo-zigbuild clippy --workspace --all-targets --target x86_64-apple-darwin ...` (SDKROOT unset): same 3 accepted errors only; `--bin nono` and `--bin nono --profile test`: clean.
- `cross test -p nono-sandbox-cli --bin nono --target x86_64-unknown-linux-gnu`: 2113 passed, 1 failed = the known `rollback_commands::tests::shorten_home_replaces_prefix` (file untouched since Phase 123). All new unix-only tests (formatter, profile-save, symlink, learn) pass there.
- `docker ps` after the runs: only the buildkit container; no orphan.

## Notes

- `QueryResult::Allowed` gained an optional `note` (omitted from JSON when absent).
- Learn now drops, with a warning, any observed directory that is a sensitive root or unresolvable, and records canonical targets; this is a behaviour change to `nono learn` output.
- WR-05 leaves the console input path untouched; HUMAN-UAT should add one non-ASCII prompt row (Windows console, not testable in CI).
- Per-site RED was shown by perturbing the fix, because the new tests use the new API and cannot compile against the pre-fix tree.

---

_Fixed: 2026-10-20_
_Fixer: Claude (gsd-code-fixer)_
_Iteration: 2_
