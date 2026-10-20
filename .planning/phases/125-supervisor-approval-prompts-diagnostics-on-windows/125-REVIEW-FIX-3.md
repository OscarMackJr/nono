---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
fixed_at: 2026-10-20T20:18:38Z
review_path: .planning/phases/125-supervisor-approval-prompts-diagnostics-on-windows/125-REVIEW-3.md
iteration: 3
findings_in_scope: 8
fixed: 8
skipped: 0
status: all_fixed
---

# Phase 125: Code Review Fix Report (round 3, final)

**Scope:** every REVIEW-3 finding: CR-01, WR-01 to WR-05, IN-01 and IN-02.
**Approach:** each fix covers the whole class, not just the cited line. Every finding was searched across the Unix and Windows paths and across `learn.rs` and `learn_windows.rs`.
**Round 3 is the final round** (operator decision). Anything new found here is listed under carry-forward for Phase 126. No round 4 was opened.

## Per-finding outcome

| Finding | Status | Commit | RED evidence | Class coverage |
|---|---|---|---|---|
| CR-01 learn drops children of a refused root; a missing write under `~` is widened before the choke point | fixed | fcbbfa55 | Linux: `test_process_accesses_refused_home_keeps_children_and_reports_refusal` failed on the first assertion (`~/proj/a.txt` was lost). `test_summary_with_only_refusals_does_not_claim_nothing_needed` failed because the summary said "No additional paths needed.". Both were run with only the new `refused` data field in place, before any behaviour change. | Unix: `classify_observed_accesses` runs on each raw access before merge or minimize, and the merged set is checked again. Windows: refusals are recorded the same way. Both: `grantable_targets` now returns refusals (`ObservedGrants`), the summary has a NOT GRANTED section, and `--json` has a `not_granted` array |
| WR-01 class test checks tokens, not sinks; learn summary, `learn_windows` sets and core `codes.rs` were not seen | fixed | be8635af | Windows host: `grant_sites_route_through_choke_point` went RED with 43 violations. These included all 6 learn summary flag literals and both `{} {}` format lines, five raw `learn_windows` set copies plus the raw ETW insert, and the core `codes.rs` legacy formatter. That was before any code change (log in the session scratchpad). | Six sets made private, with a single sink `grant_set_mut`, which is reached only through `record_observed`. The scan now also covers `nono/src`, `nono-proxy/src`, `nono-shell-broker/src` and `bindings/c/src`. |
| WR-02 a suggested target that CONTAINS an unenforced deny is still offered | fixed | 0ea0ab77 | Windows host: `unenforced_deny_inside_suggested_target_suggests_nothing` failed with `left: Some("--read C:\...\proj")`, which is the review's exact scenario | `query_path_avoiding` tests the decision target against each rule in both directions. `nono why` is the only surface on a platform where deny is not enforced (see carry-forward for learn on Windows) |
| WR-03 R4 wording untruthful for Unresolvable, the D-26 fallback, and `SensitiveRoot.describe()` | fixed (requires human verification of wording) | ce4dd21b | Windows host: `query_path_on_existing_sensitive_root_suggests_no_flag` and `refusal_reasons_are_distinct_and_truthful` failed. `nono why` details read "... narrow the existing broad grant ..." for `C:\Users\OMack` with no capability present. Linux: `sensitive_root_denial_names_the_root_without_inventing_a_grant` (the round-2 test that had pinned the untruthful text) failed, as did `unresolvable_denial_never_claims_a_sensitive_root` (list footer) and `existing_grant_guidance_is_truthful_per_reason` (protected arm). | Covers every print site: `describe()`, `refusal_guidance_line`, the D-26 `existing_grant_guidance`, the new `refusal_line` (remediation and observed-hint sites), the list counter, label and footer, profile-save (through `describe()`) and the learn summary |
| WR-04 dangling-symlink leaf saved by its link spelling | fixed | b0c14ee6 | RED was recorded before the reboot, on the assertion (see `.continue-here.md`). In this session `cross test ... query_ext::tests::dangling_symlink` ran 1 test, which passed with the fix | Both decide paths (`decide_grant_with`, `decide_existing_grant_with`) |
| WR-05 HOME race in `query_path_on_existing_sensitive_root_suggests_no_flag` | fixed (before the reboot) | b0840be2 | n/a (test-only) | Same class, found again in this round, see below (f6065ef5) |
| IN-01 exit-127 hint disappears when both decisions are refused; header always names the directory | fixed | 22dc9352 | Linux: `exit_127_hint_explains_refusal_and_names_the_suggested_target` failed. The footer ended after "but its directory is not readable" with no Fix line and no reason. | Single site |
| IN-02 surrogate-pair trim untested | fixed | 3fdd57df | Compile RED: `console_chunk_len` did not exist. The test also shows the contrast in-line: a naive `min(len, 8192)` cut ends on the high surrogate. | Single site (Windows-only) |

Additional commits:
- f6065ef5 `test(125)`: `test_supervised_consolidated_list_truncates_beyond_cap` failed twice in the Linux runs, each time on a different assertion. It passed when run alone. It reads HOME through the choke point without the env lock. While another test points HOME at a temp dir under `/tmp`, `/tmp` counts as a sensitive ancestor and the Fix-flags line changes. The test now takes `lock_env`. This is the same class as WR-05.
- 461ac140 `docs(125)`: HUMAN-UAT row 11, non-ASCII consent prompt on a real Windows console (conhost and Windows Terminal, code page 437/1252, chunk boundary).

## Deviations from the review's prescriptions (with evidence)

- **WR-01, "make the six sets private, fill only via `insert_grant(GrantDecision)`".** Implemented as `record_observed(ObservedGrants)` plus the private `grant_set_mut`. A `GrantDecision` does not carry the access mode the learn sets are keyed by (`Grant { flag, target, is_file }`), so the sink takes the choke point's batch output, which does. The class test asserts the sink rule itself: outside `#[cfg(test)]`, the only writer is `grant_set_mut`, apart from the empty initialisation in `new()`.
- **WR-01, core `codes.rs`.** Allowlisted rather than deleted. `suggested_flag_for_remediation` is public, deprecated library API, scheduled for removal at 1.0.0. The library is policy-free and the target is never widened: the guard token `(flag, path.to_path_buf())` proves the input path is echoed unchanged.
- **WR-03, D-26 for ProtectedState and Unresolvable.** Neither is reachable end to end in a test:
  - An existing grant on protected state is decided before the upgrade site. `existing_protected_grant_gets_protected_notice_not_narrow` passed before the fix and is kept only as a regression guard.
  - Unresolvable needs unresolved production roots. On Linux `dirs::home_dir` falls back to getpwuid, so a test cannot force that through the environment. A first attempt using a capability with a surviving `..` also passed before the fix, so it was deleted rather than kept as a vacuous test.
  - The mapping is therefore proven through the pure helper `existing_grant_guidance`, which went RED on the protected arm.
- **WR-03, a new behaviour beyond the review.** `existing_broad_grant_prints_narrow_message` showed that the remediation site, not the D-26 site, carries the "existing grant on `/`" case. Instead of saying "narrow" for every SensitiveRoot refusal, the formatter now says "narrow the existing broad grant" only when a capability actually exists at the refused target (`refusal_line` / `has_capability_at`).

## Class test and perturbation proof

The auto-mode permission classifier denied temporarily weakening a security check in source, with the reason "Security Weaken". That blocked the round-2 style of perturbation (edit the fix, run, restore). Two changes followed:

1. Every fix was proven RED-first: the test was written and run before the fix, as in the table above.
2. The class-test perturbations are now **permanent synthetic tests**, so they re-run on every build:
   - `learn_sink_check_rejects_raw_set_writes`: P6 is a raw `result.read_paths.insert(p)` in `learn.rs`. P5 covers raw writes in `learn_windows.rs`: a struct-literal `read_files: std::mem::take(...)`, a raw ETW insert, a `&mut` borrow, shorthand init, and assignment. Each must be RED. Reads and the field declaration must stay green.
   - `grant_flag_detector_sees_every_formatting_shape`: the learn summary line `format!("  {} {}", dir_flag, ...)`, a quoted `"--read",` argument, `{dir_flag} {}`, `--read={}`, `--read \"{}\"`, the `"--write "` concat prefix, `{flag} {}` and `--allow-domain https://{`. Each must be detected. Prose such as `--read/--write`, a plain `format!("{} {}", a, b)` and a clap `long = "read"` must not be.
   - The live-tree RED of `grant_sites_route_through_choke_point` before the WR-01 code change (43 violations, listed above) is the end-to-end perturbation: the tree itself was the unfixed state.

## Gate results (final tree, HEAD 22dc9352)

| Gate | Result |
|---|---|
| `cargo fmt --all -- --check` | clean (exit 0) |
| `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` (Windows host) | clean (exit 0) |
| `cargo test -p nono-sandbox-cli --bin nono` (Windows host) | 2106 passed, 9 failed, 2 ignored. The 9 failures are exactly the baseline: `audit_session::...discover_sessions_does_not_warn_when_legacy_audit_root_is_empty`, `config::...` x6, `exec_strategy::labels_guard::...non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap`, `profile_cmd::...test_init_allowed_when_pack_has_same_short_name`. No delta. |
| `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` | clean (exit 0) |
| same with `--all-targets` | only the 3 accepted `tests/boundary_pointer_banner.rs` dead-code errors (`nono_bin`, `combined_output`, `POINTER_TEXT`). `--bin nono --profile test`: clean |
| `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset) | clean (exit 0) |
| same with `--all-targets` | only the same 3 accepted errors. `--bin nono --profile test`: clean |
| `cross test -p nono-sandbox-cli --bin nono --target x86_64-unknown-linux-gnu` (full bin) | 2124 passed, 1 failed. The failure is the known `rollback_commands::tests::shorten_home_replaces_prefix` (file untouched since Phase 123). All new unix-only tests pass. |
| `docker ps` after the runs | only `buildx_buildkit_desktop-linux`, no orphan container |

Every new test was confirmed in the run output (`>= 1` executed, no silent zero-test selector), including `dangling_symlink_leaf_is_refused_not_emitted`, `test_process_accesses_refused_home_keeps_children_and_reports_refusal`, `learn_sink_check_rejects_raw_set_writes`, `grant_flag_detector_sees_every_formatting_shape`, `unenforced_deny_inside_suggested_target_suggests_nothing`, `existing_grant_guidance_is_truthful_per_reason` and `exit_127_hint_explains_refusal_and_names_the_suggested_target`.

## User-visible behaviour changes

- `nono learn` summary: a new "NOT GRANTED (too broad / protected / unresolvable)" section. "No additional paths needed." is no longer printed when something was refused.
- `nono learn --json`: a new top-level `not_granted` array (`path`, `reason` code, `detail`). It is present only when non-empty.
- `nono learn` on Windows: observed files are now listed under `--allow-file`. They were previously listed under the directory flag `--allow`.
- `nono why` (all platforms): sensitive-root refusal text no longer cites an "existing broad grant". Where deny is not enforced, a suggestion whose target contains a deny rule is withheld, with a reason.

## Carry-forward (Phase 126, not fixed here)

1. **HOME-race class (WR-05 class).** Many formatter and query tests reach `production_sensitive_roots()` (HOME) without `lock_env`. Only the two that were seen flaking are serialised (b0840be2, f6065ef5). A sweep, or injected roots for all choke-point callers in tests, is needed.
2. **Windows learn has no deny awareness.** `learn_windows` can suggest `--allow <dir>` for a directory that contains a profile `filesystem.deny` rule, which is not enforced on Windows. This is the WR-02 class on the learn surface. It is also the pre-existing "every ETW Create is ReadWrite" classification.
3. **WR-02 comparison on Windows** is case-sensitive and verbatim-prefix-sensitive. The same caveat is already tracked as WPATH-03 in `matching_deny_path`.
4. **D-26 ProtectedState and Unresolvable** have only pure-helper coverage, because they are unreachable end to end in tests (see Deviations).
5. **WR-04 RED** was not re-shown in this session (pre-reboot record only), because the classifier blocked the perturbation re-run. The new tests themselves pass with the fix.
6. **Scan gap:** `data/hooks/*.sh` is not scanned. It holds one static placeholder line, `nono run --allow /path/to/needed`, so it is not a live site.
7. **Tooling note:** each cross test link takes 20 to 35 minutes, because the debug binary is linked through the Windows bind mount (`ld` is IO-bound). A Docker-volume target dir for cross would make the gate practical.
8. An untracked `specs/` directory (NONO_v0.4*.md, fiskroad integration) appeared in the working tree during this session. The fixer did not create it, and it was left untouched and unstaged.

---

_Fixed: 2026-10-20T20:18:38Z_
_Fixer: Claude (gsd-code-fixer)_
_Iteration: 3 (final)_
