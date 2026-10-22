---
phase: 126-path-semantics-adaptations
fixed_at: 2026-10-21T00:00:00Z
review_path: .planning/phases/126-path-semantics-adaptations/126-REVIEW-ROUND4.md
iteration: 4
findings_in_scope: 5
fixed: 5
skipped: 0
deferred: 6
final_head: 60bf200c
status: all_fixed
---

# Phase 126: Code Review Fix Report (Round 4)

**Fixed at:** 2026-10-21
**Source review:** .planning/phases/126-path-semantics-adaptations/126-REVIEW-ROUND4.md
**Iteration:** 4

**Summary:**
- Findings in scope: 5 (operator scope: CR-01, WR-02, WR-05, WR-06, WR-07)
- Fixed: 5
- Skipped: 0
- Deferred by operator scope: 6 (WR-01, WR-03, WR-04, IN-01, IN-02, IN-03)

Work was done directly on the main checkout (`milestone/v2.13-carryforward-closeout`); no worktree was created. Every perturbation used the same method: back up the file to the scratchpad (`r5/`), perturb it, show the test RED, then copy the backup back. `git checkout` and `git restore` were not used on `crates/`. `target/debug/nono.exe` was rebuilt before the end-to-end probe.

## Fixed Issues

### CR-01: UNC loopback spellings bypassed every deny-overlap check
**Files modified:** `crates/nono-cli/src/deny_model.rs`, `crates/nono-cli/src/policy.rs`
**Commit:** fe2c499c
**Status:** fixed: requires human verification (new fail-closed class rule)
**Applied fix (minimal fail-closed variant, per operator; no FileId identity):**
- New `deny_model::is_unc_or_device_form(&Path)`. It classifies on the parsed path prefix, not on text: only `Prefix::Disk` and `Prefix::VerbatimDisk` are local. Every other form is non-local: `\\srv\share`, `\\?\UNC\…`, `\\.\…`, and non-drive verbatim forms such as `\\?\GLOBALROOT\…` and `\\?\Volume{…}\…`. Unix paths have no prefix, so it is always false there.
- `validate_deny_overlaps` runs only when some deny is active. It now refuses a grant in either of these cases:
  - its resolved form is UNC or a device path;
  - any link-hop location or hop spelling is UNC or a device path. This covers a local link whose target is a loopback share, and a later hop reached through SMB.
  
  The message names the grant: "UNC grants cannot be judged against local denies, grant the local drive path instead".
- CR-04 derived glob roots: `expand_glob_links` refuses when a link under a glob root points to a UNC or device path. It no longer records a root that no local grant can be compared with.

**Tests:**
- `unc_and_device_forms_are_classified_on_prefixes`
- `glob_deny_link_to_unc_alias_refuses` (Windows; skips loudly if the admin share or the symlink is unavailable)
- `spelling_class_mirror_table_literal_equals_glob` gains 7 rows, each expecting literal == glob == refuse:
  - `\\localhost\C$\…`, `\\127.0.0.1\C$\…` and `\\?\UNC\localhost\C$\…`, applied to both the region and the hop (6 rows);
  - a local symlink to the UNC alias of the region.
  
  A row whose UNC path is unreachable prints `SKIP … (no admin share)`. On this host all 7 rows ran and none skipped.

**Perturbations:**
- Both validate checks disabled: 4 rows went RED with `literal=false glob=false expected=true`. They were the three UNC region rows and the local-link-to-UNC row. The three UNC hop rows still refused, incidentally, through the SMB-side junction divergence the review described.
- The derived-root check disabled: `glob_deny_link_to_unc_alias_refuses` went RED. The DenySet recorded a `\\?\UNC\localhost\C$\…\other\app\secrets` root.

**End-to-end** (rebuilt `nono.exe`, `--dry-run`, scratchpad `r5/probe_cr01.ps1`): all 6 review-table probes now refuse with the UNC message, and the control grant (`--read <B>\work`) is accepted.
- Literal deny, granted as `<B>\proj`, `\\localhost\C$\…\proj`, `\\127.0.0.1\C$\…\proj`, `\\?\UNC\localhost\C$\…\proj`.
- Glob deny, granted as `<B>\other\app` and `\\localhost\C$\…\other\app`.

### WR-02: The CR-04 40-link cap refused pnpm-style workspaces
**Files modified:** `crates/nono-cli/src/policy.rs`
**Commit:** 1eb9a647
**Status:** fixed: requires human verification (subsumption logic)
**Applied fix:**
- New `derived_rule_is_subsumed`. The derived rule `(target, segs[state..])` is skipped, and not counted toward the cap, when both of these hold:
  - the canonical target lies under the canonical root of the rule whose walk met the link. That root is recovered as `link.ancestors().nth(rel parts)`;
  - the glob NFA (`glob_states_after`), run on the target's components below that root, can be at the same `state`.
- When both hold, every match through the link is a match of the parent rule at its real location. The parent walk reaches that location, because canonical paths cross no links, so it denies those matches and meets the links below them.
- Links that point outside the root are still extended and still counted. A non-UTF-8 component is never treated as subsumed (fail closed).

**Test:** `glob_deny_links_back_into_the_root_do_not_count_toward_the_cap`. It builds 41 pnpm-shaped in-root junctions plus one outside link, with `ws/**/.env`, and checks that:
- expansion succeeds;
- the real-location `.env` is denied;
- exactly one derived root is created, for the outside link;
- grants of the outside target and of an in-root target both refuse.

The existing `glob_deny_link_extension_is_bounded` (41 outside links) still refuses.
**Perturbation:** with subsumption disabled, the test went RED with "more than 40 directory links under its root could lead to a match; refusing".

### WR-06: The 60s `run_nono` bound could deadlock
**Files modified:** `crates/nono-cli/tests/deny_overlap_run.rs`
**Commit:** 388df12c
**Applied fix:**
- New `run_bounded(cmd, timeout)`, which `run_nono` now uses:
  - stdout and stderr are drained on reader threads from spawn onward;
  - `try_wait` is polled until the deadline;
  - on timeout the whole process tree is killed. On Windows this is `taskkill /T /F /PID`. On Unix the child runs in its own process group (`CommandExt::process_group(0)`) and is killed with `kill -KILL -- -pgid`; `child.kill()` is a backstop;
  - output is collected with a 10s `recv_timeout` grace, so the helper can never block.
- No Job Object helper is reachable from an integration test (nono-cli has no lib target), so `taskkill /T` is used.

**Test:** `run_bounded_kills_the_tree_and_drains_large_output`. It covers two cases:
- a shell whose grandchild (`ping -n 120` / `sleep 120`) holds the pipes must return within 30s after a 2s timeout;
- about 160 KB of output must complete without timing out.

**Perturbation:** with the round-3 helper restored (no draining; only nono killed), the test went RED: "run_bounded blocked 120.85s after the timeout (grandchild held the pipes)". All 9 `deny_overlap_run` tests pass with the fix.

### WR-07: The spelling-table test mutated the process-global cwd
**Files modified:** `crates/nono-cli/src/policy.rs`
**Commit:** 9945fed6
**Applied fix:**
- The relative-spelling rows (`app`, `./app`, `../Region/app`) now run in a child test process, `spelling_class_relative_row_child`. That test is `#[ignore]` and is a no-op unless the table invokes it with `--exact --ignored`.
- The child is started with `Command::current_dir(row cwd)`, and the row is passed in the child's own environment.
- The parent no longer calls `set_current_dir` and no longer takes `ENV_LOCK`. `CwdGuard` is removed.
- Both halves share `spelling_mirror_decide`, so the deny sets are built identically.

**Perturbation:** with the child started in `temp_dir()` instead of the row's directory, the table went RED: "child test reported no row for "app"". This proves the relative rows really resolve in the child's cwd and are not vacuous. On Linux (`cross test`) the subprocess rows also ran and passed.

### WR-05: Unix `..`-after-link grants refused under every deny
**Files modified:** `crates/nono/src/path.rs`, `crates/nono-cli/src/deny_model.rs`
**Commits:** 60bf200c (fix(126): r4-wr-05). The `deny_model.rs` half and most of `path.rs` were captured, unperturbed except for one line, by the foreign commit **4df47f0f "Pinning a new head"**. Another session made that commit while the path.rs perturbation was in place, and it carries no DCO. 60bf200c removes the perturbation line and completes the fix. History was not rewritten, per coordinator instruction.
**Status:** fixed: requires human verification (Unix semantics; the Linux e2e test is not runnable in the cross container)
**Applied fix:**
- In `canonical_spelling_through` (Unix):
  - the path up to the last `..` is canonicalized physically, following the link and any later links, and the remaining names are appended;
  - if resolution fails, the walk errors, so the grant is refused (fail closed).
- `validate_deny_overlaps` keeps the dotted-spelling refusal only as a fail-closed fallback.
- Mirror agreement: a hop spelling that leaves the link (`spelling` not under `loc`) is also refused by a glob when `may_match_under_dir(loc)`, meaning a match could exist through the link. This is the glob analogue of the literal rule "hop at or under a deny". Without it, the table row `region/app/../app` diverged as `literal=true glob=false`. On Windows `..` is lexical, so a spelling never leaves its hop and Windows behaviour is unchanged.

**Tests:**
- `link_hops_resolve_parent_dir_physically_on_unix` now asserts the spelling is the physical `b/t`.
- `dot_after_link_spelling_is_judged_physically_under_both_mirrors` replaces the old refuse-always test. Its three rows are:
  - unrelated: both mirrors accept;
  - through a link in the region: both refuse;
  - landing in the region: both refuse.
  
  None of them refuses with "cannot be judged".

**Perturbations (cross test, linux-gnu):**
- Escaped-hop glob rule disabled: RED. The new test failed with "through a link in the region glob: Ok(())", and the spelling table failed with `dot-dot after the hop … literal=true glob=false`.
- Raw Unix tail restored in `path.rs`: RED. The lib test got `a/l/../t` instead of `b/t`, and the "unrelated" row refused with "cannot be judged".

## Deferred Issues (operator scope)

- **WR-01** (a literal directory deny does not cover links inside it) and **WR-04** (TOCTOU between the check and label application): design questions, moved to a follow-up phase.
- **WR-03, IN-01, IN-02, IN-03:** out of scope this round.

## Notes for the operator

- **CR-01 scope interpretation.** "A link inside a grant whose target is a UNC loopback" was implemented for links in the grant's own spelling (hop locations and spellings) and for links under glob roots (CR-04 derived roots). A link *beneath* a granted directory is not walked; that is the WR-01 class, which is deferred.
- **CR-01 deny side not changed.** A deny entry that is itself a resolvable UNC path (for example `\\localhost\C$\proj\secret`) is still accepted under D-12. A local grant aliasing it would not be compared. Refusing UNC deny roots would change the locked decision D-12, so that needs an operator call.
- **Foreign commit 4df47f0f** ("Pinning a new head", no DCO, made by another session) captured the WR-05 work in progress together with a perturbation line in `path.rs`. 60bf200c corrects it. History was not rewritten.
- **Pre-existing `--all-targets` failure on apple-darwin.** `cargo-zigbuild clippy --workspace --all-targets --target x86_64-apple-darwin` fails in `tests/boundary_pointer_banner.rs` with dead code (`nono_bin`, `combined_output`, `POINTER_TEXT`). That file was not touched this round. The checklist gate, which runs without `--all-targets`, is clean.

## Final Gates (HEAD 60bf200c)

**Formatting and host lint:**
- `cargo fmt --all -- --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: clean.

**Cross-target lint:**
- `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: exit 0.
- `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset): exit 0. It was run on the same crate content as the final HEAD (before the commit and the perturbation runs).

**Host tests:**
- `-p nono-sandbox-cli --bin nono`: 2254 passed, 9 failed. All 9 failures are the known baseline (config/home, audit_session, labels_guard, profile_cmd).
- `--bin nono-agentd`: 189 passed.
- `--test deny_overlap_run`: 9 passed.
- `-p nono-sandbox --lib`: 992 passed.

**Linux tests (cross test, linux-gnu, at final HEAD):**
- `path::`: 26 passed.
- `--bin nono` filtered on `deny_model::`, `spelling_class`, `glob_deny` and `every_profile_deny`: 58 passed and 1 ignored (the child-only test). This includes `dot_after_link_spelling_is_judged_physically_under_both_mirrors`.

**Not run:** the Linux `deny_overlap_run` e2e tests, because the cross container has no Landlock.

---

_Fixed: 2026-10-21_
_Fixer: Claude (gsd-code-fixer)_
_Iteration: 4_
