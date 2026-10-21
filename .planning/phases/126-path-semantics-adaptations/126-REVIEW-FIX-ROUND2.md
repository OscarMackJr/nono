---
phase: 126-path-semantics-adaptations
fixed_at: 2026-10-21T12:27:47Z
review_path: .planning/phases/126-path-semantics-adaptations/126-REVIEW-ROUND2.md
iteration: 2
findings_in_scope: 6
fixed: 6
skipped: 0
deferred: 4
status: all_fixed
---

# Phase 126: Code Review Fix Report (Round 2)

**Fixed at:** 2026-10-21
**Source review:** .planning/phases/126-path-semantics-adaptations/126-REVIEW-ROUND2.md
**Iteration:** 2

**Summary:**
- Findings in scope: 6 (operator scope: WR-01, WR-03, WR-02 (docs/text only), IN-01, IN-04, IN-07)
- Fixed: 6
- Skipped: 0
- Deferred by operator scope: 4 (IN-02, IN-03, IN-05, IN-06)

Work was done directly on the main checkout (`milestone/v2.13-carryforward-closeout`), as the operator instructed; no worktree was created. Every perturbation used the same method: back up the file to the scratchpad, perturb it, show the test RED, then copy the backup back. `git checkout` and `git restore` were not used on `crates/`.

## Fixed Issues

### WR-01: Link-hop locations of directory grants did not get the glob directory rule

**Files modified:** `crates/nono/src/path.rs`, `crates/nono-cli/src/deny_model.rs`
**Commit:** 6ab8f384
**Status:** fixed: requires human verification (classification-rule change)

**Applied fix:** this is broader than the review's literal suggestion, because the same gap exists for file grants.
- New library function `nono::path::collect_link_hop_spellings`. It returns each hop paired with the grant's full spelling through that hop, i.e. the `current` path the walk was resolving when it crossed the hop. `collect_link_hops` now delegates to it.
- New `deny_model::glob_covers_grant` is the single glob rule for every location a grant is reachable at: the resolved path and every hop alike.
  - A hop refuses when the link name itself matches the glob. This mirrors D-13's literal rule, where a hop at a deny refuses.
  - The grant spelled through the hop is judged exactly like the resolved grant: the directory rule (`may_match_under_dir`) for directories, `matches` for files.
- `validate_deny_overlaps` uses `glob_covers_grant` for every location.

**Why not the review's `matches(hop) || may_match_under_dir(hop)`:**
- It over-refuses when the hop is a strict ancestor of the grant. For example, a grant of `proj/link/sub` would be judged as if it were all of `proj/link`.
- It leaves the sibling case open: a file grant reached through a directory link inside the root. That file is exposed at `proj/link/secrets/a.key`, and only the spelling sees it.

**Tests:**
- `glob_root_dir_grant_through_link_inside_root_refuses`: the review's case. Deny `proj/*/secrets/*.key` with a directory grant `proj/app -> other/app`; the test asserts the resolved location is outside the root and the link name alone does not match.
- `glob_root_file_grant_through_dir_link_inside_root_refuses`: the file sibling, plus a non-matching negative.
- `literal_and_glob_checks_agree_on_directory_link_hops`: the mirror-agreement test. The deny region `proj` is expressed once as a literal deny and once as a glob. A link inside the region refuses under both checks and a link outside refuses under neither. It also compares `grant_overlaps_deny` against `glob_covers_grant` hop by hop.
- `link_hop_spellings_pair_each_hop_with_the_path_through_it` (nono-sandbox lib).
- Links are symlinks on Unix and junctions (`mklink /J`) on Windows.

**Perturbation:** reverting hops to the point rule (`if is_hop { return glob.matches(loc) }`) made all 3 deny_model tests RED, both on the Windows host and under `cross test --target x86_64-unknown-linux-gnu`.

### WR-03: The `?[]{}` gate also ran on expanded entries

**Files modified:** `crates/nono-cli/src/policy.rs`, `crates/nono-cli/src/capability_ext.rs`, `crates/nono-cli/src/sandbox_prepare.rs`, `crates/nono-cli/tests/deny_overlap_run.rs`
**Commit:** 8fcd790f
**Status:** fixed: requires human verification (gate placement)

**Applied fix:**
- `add_deny_entry_inner` now takes `raw` and `path_str` separately. The metacharacter gate and the glob-vs-literal decision (`raw.contains('*')`) use the raw entry only. The redundant post-expansion prefix metacharacter gate is gone: the literal prefix is walked and compared as path text and is never compiled as a glob.
- New `policy::add_expanded_deny_entry(raw, expanded, ..)`. `add_deny_entry` (the group caller, raw `~/...`) passes the same string twice.
- Profile `policy.add_deny_access` (`capability_ext.rs`): each raw entry is token- and var-expanded on its own, so its raw text travels with every value it expands to. A dynamic-token entry has no `*`, so its values are literal.
- Manifest (`sandbox_prepare.rs`): the raw deny strings are captured index-aligned before `expand_vars`, after the existing `validate_raw_path_entry` pre-expansion gate. A length mismatch is an error.
- It stays fail-closed: `? [ ] { }` in a raw entry still refuses.

**Residuals (fail closed, documented in code):**
- Expanded text that lands in the wildcard remainder (e.g. raw `/a/*/$X` with `X=[b]`) is refused by `compile_remainder`.
- An expanded `*` inside the prefix of a raw glob makes the split happen earlier. That gives a broader root, so it refuses more, never less.

**Tests:**
- `expanded_deny_entry_judges_glob_syntax_on_raw_only` covers both directions:
  - accepted: a literal raw entry with a bracketed expansion; a glob raw entry with a bracketed prefix, where the root is recorded and the existing match is denied; an expansion containing `*` stays literal;
  - refused: raw `[r]`, `?`, `{a}` and `x}`.
- `test_profile_deny_under_bracketed_workdir_is_accepted`: `from_profile` with workdir `proj [v2] {x}`.
- `run_config_manifest_deny_under_bracketed_workdir_is_not_refused_as_glob`: `--config` end-to-end. It asserts there is no D-11 refusal and that the run reaches "Applying sandbox". On Windows the launch then stops on `cmd.exe` executable coverage, which is unrelated to this fix.

**Perturbations:**
- Gating on the expanded string made all three positive tests RED.
- Deciding glob-ness from the expanded string made the unit test RED.
- Removing the gate made the fail-closed half RED (plus `deny_entry_rejects_unsupported_meta_without_star`).

### WR-02: Refusal text and docs claimed `bypass_protection` resolves every refusal

**Files modified:** `crates/nono-cli/src/deny_model.rs`, `crates/nono-cli/src/policy.rs` (test only), `docs/cli/features/profile-authoring.mdx`, `docs/cli/development/windows-filesystem-parity-contract.mdx`
**Commit:** f83e043e
**Status:** fixed (text and docs only; bypass semantics are unchanged)

**Behaviour verified against `policy::apply_deny_overrides` before writing:**
- A bypass removes only denies, and glob roots, at or under the bypassed path (`retain_paths` / `retain_glob_roots`).
- The bypassed path must be covered by a user-intent allow (`paths_start_with(&canonical, &cap.resolved)`).
- So for an allowed directory G inside a denied directory D (CR-01):
  - bypassing G passes the coverage check but leaves D, and the launch is still refused;
  - bypassing D errors with "has no matching grant";
  - only allowing D and bypassing D resolves it.
- Glob roots behave the same way.

**Applied fix:**
- One shared `OVERLAP_REMEDY` text now backs both the Linux and Windows refusal messages. It names the remedies that work: narrow or remove the allow; exclude the deny's group; allow and bypass the whole denied path. It says explicitly that a subpath bypass does not resolve a grant inside a denied directory or glob root.
- The parity contract bullet and the profile-authoring guide were corrected: the glob bullet, and a new `<Warning>` under "Override a Deny Rule" with the `.docker/cli-plugins` example.

**Tests:**
- `dir_grant_inside_denied_dir_bypass_semantics_match_refusal_text` (policy) drives `apply_deny_overrides` + `validate_deny_overlaps` through all three bypass shapes and asserts the refusal wording.
- `dir_grant_with_deny_child_conflicts` asserts the shared remedy on both platforms.

**Perturbation:** restoring the old remedy text made both RED.

**OPERATOR DECISION (not changed here):** the bypass-subpath semantics diverge by platform.
- On macOS a subpath bypass works: Seatbelt emits a more specific allow rule.
- On Linux and Windows a subpath bypass does not lift the broader deny, so the CR-01/CR-02 refusals have no narrow remedy. The user has to grant and bypass the whole denied path, or exclude the group.

Review option (a), letting a Linux/Windows bypass of D succeed when user grants exist strictly inside D, is a policy change and remains an open operator decision. The parity contract records it as an open design decision.

### IN-01: Parity contract and Linux refusal header did not describe the new rules

**Files modified:** `crates/nono-cli/src/deny_model.rs`, `docs/cli/development/windows-filesystem-parity-contract.mdx`
**Commit:** a2e71662

**Applied fix:**
- The contract now states:
  - the bidirectional directory rule, with both conflict labels (CR-01);
  - that `System` exact-equal file grants are dropped too, on every launch and revalidation path (CR-03);
  - that every link hop is checked, for literal and glob denies (D-13, R2 WR-01).
- The Linux header now reads "N deny rule(s) conflict with an allowed path", matching Windows.

**Test:** `dir_grant_with_deny_child_conflicts` asserts the header on both platforms. Restoring the old Linux header made it RED under `cross test` (linux-gnu).

### IN-04: Daemon deny metacharacter set drifted from the CLI's

**Files modified:** `crates/nono-cli/src/deny_model.rs`, `crates/nono-cli/src/policy.rs`, `crates/nono-cli/src/profile/mod.rs`, `crates/nono-cli/src/agent_daemon/deny_groups.rs`
**Commit:** ed49d502

**Applied fix:**
- `deny_model`, which `nono-agentd` already `#[path]`-includes, now owns `DENY_REJECTED_META`, `GLOB_META`, `strip_verbatim_text`, `deny_body_has_rejected_meta` and `body_has_glob_meta`.
- The CLI deny gate (`policy.rs`), the profile-load gate (`profile/mod.rs`, a third copy found while tracing the class) and the daemon resolver all call them.
- The daemon now ignores a `\\?\` prefix and catches `}`.

**Test:** `glob_detection_agrees_with_cli_deny_gate` (Windows; runs in both `--bin nono` and `--bin nono-agentd`). The old daemon set made it RED.

### IN-07: Test gaps

**Files modified:** `crates/nono-cli/src/validated_caps.rs`, `crates/nono-cli/src/deny_model.rs`
**Commit:** e8fd1d21

**Applied fix:**
- `revalidate_never_grants_system_file_equal_to_deny` now pins each half of CR-03 on its own:
  - the revalidation must succeed with the grant dropped (the drop);
  - `validate_deny_overlaps` must refuse a deny-equal System grant directly (no source exemption).
- `dir_grant_inside_denied_dir_conflicts` asserts the exact "deny X covers allowed directory Y" wording, and that the conflict is not labelled "overlaps allowed parent".

**Perturbations:** each of the following made the corresponding test RED:
- removing only the mint drop;
- restoring only the source exemption;
- relabelling the CR-01 branch.

The review's third IN-07 note, that the WR-01 Linux e2e was not run, is still a host limit: the cross container does not run Landlock.

## Deferred Issues (operator scope: not fixed)

### IN-02: WR-07 fail-closed answer on an unsplittable pattern is global, not scoped to the root
**File:** `crates/nono-cli/src/deny_model.rs` (`matches_with`)
**Reason:** deferred by operator scope. It is unreachable through `add_deny_entry_inner`, but `DenySet::from_parts` is public.

### IN-03: Lexical `..` is not mirrored by `normal_component_count`/`relative_after`; verbatim paths differ from the OS
**File:** `crates/nono/src/path.rs`, `crates/nono-cli/src/deny_model.rs`
**Reason:** deferred by operator scope. It is latent, because the canonical root base is `..`-free.

### IN-05: The D-18 allow-field list omits the `filesystem.unix_socket*` grant fields
**File:** `crates/nono-cli/src/profile/mod.rs`
**Reason:** deferred by operator scope.

### IN-06: The CR-03 mint-time drop is silent
**File:** `crates/nono-cli/src/validated_caps.rs`
**Reason:** deferred by operator scope.

## Final Gates

All were run on the main checkout at e8fd1d21.

**Formatting and lint (host):**
- `cargo fmt --all -- --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: exit 0.

**Cross-target lint:**
- `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: exit 0.
- `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset): exit 0.
- Extra: `cross clippy -p nono-sandbox-cli -p nono-sandbox --lib --bins --test deny_overlap_run --profile test` (linux-gnu, cfg(test)): exit 0.
  - A full linux `--all-targets` run fails only in `tests/boundary_pointer_banner.rs` (unused-item errors, last touched in 09368027 during Phase 119). That is pre-existing and was not touched here.

**Host tests:**
- `cargo test -p nono-sandbox-cli --bin nono`: 2238 passed, 9 failed, 2 ignored. The 9 failures are exactly the known baseline: audit_session ×1, config::tests ×6, labels_guard ×1, profile_cmd short_name ×1.
- `cargo test -p nono-sandbox-cli --bin nono-agentd`: 182 passed.
- `cargo test -p nono-sandbox-cli --test deny_overlap_run`: 5 passed.
- `cargo test -p nono-sandbox --lib path::`: 28 passed.

**Linux tests (`cross test --target x86_64-unknown-linux-gnu`):** 78 passed, 0 failed across 12 `--bin nono` filters. Every filter ran at least one test:
- `deny_model::`: 29, including the Unix symlink hop tests and the hop mirror test.
- `validated_caps::`: 5.
- `glob_deny`: 17.
- `expanded_deny`, `deny_entry_rejects`, `raw_path_entry`, `dir_grant_inside_denied_dir_bypass` and `test_profile_deny_under_bracketed`: 1 each.
- `test_prepared_caps`: 2.
- `path_pattern`: 12.
- The Linux built-in sweep `test_all_groups_no_deny_within_allow_overlap`: 1.
- `apply_deny_overrides`: 7.

`-p nono-sandbox --lib path::` passed 24.

**Not run:** the Linux `deny_overlap_run` integration tests. They spawn nono under Landlock, which the cross container does not run.

---

_Fixed: 2026-10-21_
_Fixer: Claude (gsd-code-fixer)_
_Iteration: 2_
