---
phase: 121-proxy-path-policy-pack-trust-fail-closed
fixed_at: 2026-10-15T00:00:00Z
review_path: .planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-REVIEW.md
iteration: 1
findings_in_scope: 6
fixed: 5
skipped: 1
status: partial
---

# Phase 121: Code Review Fix Report

**Fixed at:** 2026-10-15
**Source review:** .planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-REVIEW.md
**Iteration:** 1

**Summary:**
- Findings in scope: 6 (CR-01, WR-01 to WR-05; Info findings out of scope)
- Fixed: 5 (CR-01, WR-01, WR-02, WR-04, WR-05)
- Skipped: 1 (WR-03, architectural; see below)

All fixes were made in an isolated worktree, one commit per finding, each with the DCO sign-off and co-author trailers (checked with `git log -1 --format=%B`). The RED and perturbation evidence below is what was actually run. It is the fixer's self-check, not independent security evidence.

Protocol for every perturbation: `git status --porcelain crates/` was empty before the edit. One scratch edit in one file, located by symbol (the `git diff --stat` showed it applied). Tests were run, then `git checkout -- <file>`, then `git status --porcelain crates/` was empty again ("restored"). No perturbation was committed.

## Fixed Issues

### CR-01: In `url_path` mode the forward gate compares against a re-derived path

**Files modified:** `crates/nono-proxy/src/credential.rs`, `crates/nono-proxy/src/config.rs`, `crates/nono-proxy/src/reverse.rs`
**Commit:** b696acd1
**Applied fix (operator decision 2026-10-15):**
- `validate_substituted_url_path` now refuses any `/` in a `url_path` credential at load. The check is unconditional: it applies even when the route has no `path_pattern` or `path_replacement`.
- The error names the route and the class (`'/'`, path-shaping). It never contains the credential. It names the remedy: a base64url-encoded credential or `inject_mode 'header'`. The doc comment says the same.
- This supersedes the earlier allow-`/` interpretation from plan 06. Standard-base64 tokens that contain `/` are now refused.
- Corrected the doc comments on `forward_path_matches_policy`, `resolve_upstream_target` and the `handle_reverse_proxy` gate call site. They now say plainly that in `url_path` (and `query_param`) mode the gate compares against the post-splice path and cannot see the splice. What keeps the spliced path structurally equal to the evaluated one is the load-time rejection: no `/`, no dot segment, no ambiguity atom, no added empty segment.
- Moved the validator above `build_default_tls_connector`'s doc block, so rustdoc attaches each doc comment to the right function again. This is the same doc block IN-01 flagged; it was rewritten here anyway.
- Did not implement the gate rewrite that compares against the evaluated path plus the credential (not chosen).

**Tests:**
- `wr03_benign_and_base64_credentials_load` became `wr03_benign_and_base64url_credentials_load`. The `abc/def+ghi==` row is gone. It now asserts that `abc123` and a Telegram-style `123456:abc_def-ghi==` load.
- New regression test `credential::tests::cr01_slash_in_url_path_credential_refused_at_load`. It follows the review's trace (pattern `/bot{}/`, credential with `/`, the `..` request described in the doc comment) and checks that the credential is refused at load. Rows: `abc/def` with `/bot{}/` and with `/bot{}/getMe`, `abc/def+ghi==`, a sentinel credential, and a route with no template. Each row asserts that the error names the route, the `'/'` class and base64url, and that neither Display nor Debug contains the credential.

**RED:** before the fix, `cargo test -p nono-sandbox-proxy --lib -- credential::tests::cr01 credential::tests::wr03` ran 4 tests: 3 passed, and `cr01_slash_in_url_path_credential_refused_at_load` FAILED (panicked at its `expect_err`; `abc/def` loaded).
**Perturbation:** the `/` check was changed to `if false && secret.contains('/')`. The full proxy lib then ran 417 tests: 416 passed, 1 red (`cr01_slash_in_url_path_credential_refused_at_load`). Restored.

### WR-01: `url_path` template validation does not require a leading `/`

**Files modified:** `crates/nono-proxy/src/config.rs`, `crates/nono-proxy/src/credential.rs`
**Commit:** 7f627814
**Applied fix:**
- `validate_url_path_templates` refuses a `path_pattern` or effective `path_replacement` whose probe does not start with `/`, with the error "route '<label>': <field> must start with '/'; refusing to start". The check runs before the other shape checks.
- The url_path credential probe also refuses `@` (an authority delimiter).
- `:` is deliberately NOT refused: Telegram-style `id:token` bot credentials, the canonical url_path use, contain it. With the leading-`/` rule the credential can no longer reach the authority, which is the only place `:` matters. This is documented in the validator's doc comment.

**Tests:**
- New `config::tests::wr01_url_path_template_must_start_with_slash`. Replacements `{}/`, `x{}`, `bot{}/getMe`, `./bot{}/` and `?{}` are refused, and each error names the route and the class. Patterns `bot{}/`, `{}/` and `x{}` are refused both with and without an explicit replacement.
- Added the row `u@evil.example` to `wr03_path_shaping_credentials_fail_closed`.

**RED:** both tests FAILED before the fix (`cargo test -p nono-sandbox-proxy --lib -- wr01_url_path_template wr03_` ran 10 tests: 8 passed, 2 failed).
**Perturbation:**
- (a) Leading-`/` check made `if false && ...`: 418 run, 1 red (`wr01_url_path_template_must_start_with_slash`). Restored.
- (b) `secret.contains('@')` replaced by `false`: 418 run, 1 red (`wr03_path_shaping_credentials_fail_closed`). Restored.

### WR-02: The verifier assumed artifact key == install-relative path

**Files modified:** `crates/nono-cli/src/profile_runtime.rs`, `crates/nono-cli/src/policy.rs`, `crates/nono-cli/src/package_cmd.rs`
**Commit:** 22d92765
**Applied fix (operator direction: reuse the installer's mapping):**

New `read_pack_layout`:
- Reads `package.json` once and runs the installer's own `validate_manifest_install_paths`.
- Maps every manifest artifact key with the installer's own `installed_artifact_relative_path`. Both functions were made `pub(crate)`; nothing was re-derived.
- `package.json` maps to `package.json`, the installer's fixed path for the manifest.

The new checks fail closed on:
- a missing or invalid manifest;
- a manifest artifact the installer would refuse;
- a duplicate key;
- a lockfile artifact the manifest does not declare (unmapped);
- a manifest artifact missing from the lockfile. Such an artifact could be loaded but would never be hash-checked.

What now uses the mapping:
- `verify_locked_artifact_hashes`, the trust-bundle `installed_path` binding in `verify_stored_bundles`, and the session-hook "declared artifact" check in `verify_profile_packs` all use the installer mapping. The session-hook check compares path components, so it also no longer depends on the platform's path separator.
- The `package.json` trust-bundle entry is Sigstore-verified from the same bytes the layout was parsed from.
- `verify_pack_trust` now takes the layout. Both callers (`verify_profile_packs` and `load_package_groups`) read the layout once and verify that same layout.
- `load_package_groups` finds the Groups artifact by its manifest type through the layout, not by the literal key `groups.json`.

**Tests:**
- New `verify_pack_trust_follows_installer_layout_when_key_differs_from_path`. It builds an installer-shaped pack: profile `claude.json` installed at `profiles/claude.json`, instruction `CLAUDE.md` at `instructions/CLAUDE.md`, hook `src/before.sh` at `hooks/before.sh`. The fixture's paths are cross-checked against the real `installed_artifact_relative_path`. With `bundle: {}` stubbed, the test asserts that the only failure is at the Sigstore stage, with none of the pre-pass rejection phrases.
- New tests:
  - `verify_pack_trust_rejects_lockfile_artifact_not_in_manifest`
  - `verify_pack_trust_rejects_manifest_artifact_not_in_lockfile`
  - `verify_profile_packs_session_hook_uses_installer_path`
  - `verify_profile_packs_rejects_undeclared_session_hook`
  - `policy::tests::load_package_groups_finds_groups_artifact_by_type_not_key` (Groups artifact published as `policy-groups.json`)
- Existing pack-trust fixtures now ship a real manifest. Keys `a.json` and `b.json` became `hooks/a.sh` and `hooks/b.sh`, so key equals path under the installer mapping. Each test still reaches the check it names.
- `load_package_groups_rejects_groups_json_not_in_lockfile` now asserts the "not a declared Groups artifact" rejection.
- `load_package_groups_rejects_groups_json_without_trust_bundle` now asserts `.nono-trust.bundle` specifically. The old either/or assertion is gone.
- The review's suggestion to build the fixture from the real `write_supporting_artifacts` + `update_lockfile` output was not used: both need registry-pull types (`VerifiedDownloads`, `PullResponse`). The installer mapping function is exercised directly instead.

**RED:** before the fix, the 4 first-written tests (`cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_pack_trust_ policy::tests::load_package_groups_finds`) ran 4 and FAILED 4:
- installer-shaped pack: "is missing artifact 'CLAUDE.md'";
- groups by type: "ships groups.json that is not a lockfile artifact";
- the two set-equality tests reached the Sigstore stage instead of failing closed.

After the fix, the selector `profile_runtime::tests::verify_ policy::tests::load_package_groups_` ran 25 tests and all 25 passed.

**Perturbation** (selector above, 25 tests each row):

| Row | Scratch edit | Red |
|---|---|---|
| W2a | hash pass joins the raw key instead of the mapped path | 3 red: `verify_pack_trust_follows_installer_layout_when_key_differs_from_path`, `verify_profile_packs_session_hook_uses_installer_path`, `load_package_groups_finds_groups_artifact_by_type_not_key` |
| W2b | bundle binding compared to the raw key instead of the mapped path | same 3 red |
| W2c | bundle binding check disabled | 1 red: `verify_stored_bundles_rejects_installed_path_that_differs_from_artifact` |
| W2d | manifest-artifact-must-be-locked check disabled | 1 red: `verify_pack_trust_rejects_manifest_artifact_not_in_lockfile` |
| W2e | unmapped-lockfile-artifact check disabled | 1 red: `verify_pack_trust_rejects_lockfile_artifact_not_in_manifest` |
| W2f | `load_package_groups` looks up the literal `groups.json` key | 1 red: `load_package_groups_finds_groups_artifact_by_type_not_key` |
| W2g | session-hook check reverted to `locked_pkg.artifacts.contains_key` | 1 red: `verify_profile_packs_session_hook_uses_installer_path` |
| W2h | session-hook check disabled | 1 red: `verify_profile_packs_rejects_undeclared_session_hook` |
| W2i | `package.json` entry re-read from disk instead of using the layout bytes | NOTHING red (residual; see below) |

All rows restored.

**Residual (W2i):** the "manifest verified from the bytes its layout came from" binding is only observable if `package.json` is swapped between two reads. No deterministic test can race that. This is the same class as the accepted P11 residual and is defense in depth.

### WR-04: The new lockfile/groups tests can make the cached `load_embedded_policy()` fail

**Files modified:** `crates/nono-cli/src/policy.rs`
**Commit:** 592984b8
**Applied fix:**
- Under `cfg(test)`, the OnceLock-cached `load_embedded_policy()` no longer calls `load_package_groups`. A comment explains why.
- The pack-group tests already call `load_package_groups` directly.
- Production builds are unchanged and still fail closed on untrusted pack groups.
- Consequence: no unit test exercises the `load_embedded_policy -> load_package_groups` call itself. It is a single unconditional line in non-test builds.

**Test:** new `policy::tests::load_embedded_policy_does_not_read_pack_groups_in_tests`. It holds the env lock, installs an untrusted pack with `groups.json`, and requires `load_embedded_policy()` to return Ok without the pack group.
**RED:** run alone (cold cache), before the fix: 1 run, 1 FAILED (panicked at its `expect`; `load_package_groups` returned Err).
**Perturbation:** removed the `#[cfg(not(test))]` attribute, then ran the test alone: 1 run, 1 red. Restored.
**Note:** RED and perturbation are deterministic only when the test runs alone, with a cold cache. Inside the full suite another test may warm the cache first. That ordering dependence is exactly the flake class being fixed.

### WR-05: `--dry-run` fails on any unverifiable pack with `groups.json`

**Files modified:** `crates/nono-cli/src/profile_runtime.rs`
**Commit:** d1dc6788
**Applied fix:**
- The dry-run recovery contract in the comment was not real. No docs or code implement a dry-run recovery flow; the only source was the comment's own "(or while recovering missing metadata)".
- Per the operator rule, behavior was left fail-closed and the comment was corrected. It now says that any pack shipping `groups.json` is fully trust-verified on every invocation, `--dry-run` included, because pack groups are policy merged through `load_embedded_policy -> load_package_groups`. The remedy it names is `nono pull <pack> --force`.

**RED / perturbation:** not applicable (comment-only change, no behavior to perturb). The fail-closed behavior itself is pinned by the existing `load_package_groups_rejects_*` tests.

## Skipped Issues

### WR-03: Pack profile bytes are parsed before verification and never bound to the verified bytes

**File:** `crates/nono-cli/src/profile_runtime.rs:828-866` (call site), `profile_runtime.rs:97-191`
**Reason:** skipped as architectural, per the operator rule. No code was changed for this finding.
**Original issue:** `verify_profile_packs` receives a `Profile` already parsed from an earlier, separate read of `profiles/<name>.json`. A writer to the pack store can swap the file between load and verify. The "one read" claim in the plan 01 summary does not hold for profile packs.

Why this was not fixed:
1. **The review's two candidate fixes are different designs.**
   - (a) Carry digests of the parsed bytes on `Profile`. Pack-store profile bytes are read in at least four places: the pack branch of `load_profile_with_context`, `load_registry_profile_with_context`, the pack branch of `load_base_profile_raw` (for `extends`), and sibling `extends` resolution inside a pack's `profiles/` directory. The digests would also have to flow through `merge_profiles`.
   - (b) Verify the pack before parsing and parse from the verified bytes. This reorders profile resolution, which currently happens early in `command_runtime`, before `prepare_profile_with_context` verifies.
   - Choosing between them is a design decision for the profile resolver.
2. **Neither design closes the window the finding describes.** Pack hook scripts are re-read later, by `install_profile_hooks` and at session-hook execution, after verification. Closing that needs a verify-then-load model for every pack file, for example executing or loading from a private copy of the verified bytes. That is broader than this finding.
3. **A partial fix would make the claim look closed when it is not.**

**Recommended follow-up:**
- Decide between (a) and (b) together with the hook re-read window as a single design item.
- Correct the plan 01 SUMMARY claim in the same change. This fixer did not edit prior plan summaries.
- Related, not in the review: `install_profile_hooks` also runs on `--dry-run`, where pack verification is skipped. It copies hook scripts into `~/.claude/hooks/` from a pack that has not been verified on that invocation. Flagged for the same follow-up.

## Gates (final tree, worktree HEAD 22d92765, exit codes as reported)

| Gate | Command | Result |
|---|---|---|
| fmt | `cargo fmt --all -- --check` | exit 0 |
| workspace clippy | `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` | exit 0 |
| proxy lib | `cargo test -p nono-sandbox-proxy --lib` | exit 0; `running 418 tests`, 418 passed (baseline 416, plus `cr01_...` and `wr01_url_path_template_...`) |
| payload surface scan | `cargo test -p nono-sandbox-proxy --test payload_surface_scan` | exit 0; 4 passed |
| touched CLI modules | `cargo test -p nono-sandbox-cli --bin nono -- policy:: profile_runtime:: package_cmd:: query_ext::` | exit 0; `running 172 tests`, 172 passed |
| full CLI bin | `cargo test -p nono-sandbox-cli --bin nono` | exit 101; 1777 run, 1763 passed, 12 failed, 2 ignored (see below) |
| linux-gnu cross clippy | `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` | exit 0 (Docker 29.7.2; 66m 36s) |
| apple-darwin clippy | `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset) | exit 0 |

Full CLI bin failures (12) compared with the phase-base commit 008aa839:
- 9 are the documented Windows baseline: the six `config::tests::*` home/state-dir tests, `audit_session::tests::discover_sessions_does_not_warn_when_legacy_audit_root_is_empty`, `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`, and `exec_strategy::labels_guard::tests::non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap`.
- 2 broker tests (`broker_launch_assigns_child_to_job_object`, `write_deny_low_il_broker_no_pty_prevents_child_write_to_medium_il_file`) also FAIL at 008aa839, confirmed in a detached baseline worktree.
- 1 timing test, `output::tests::attestation_downgrade_banner_cold_vs_warm_dedup_marker_latency` (a 100 ms bound on a file stat), is flaky on this host:
  - fixed tree: it failed once, then passed 3 of 3 re-runs;
  - base tree: it failed 1 of 3.
- None of these are in files this fix touched.

Cross-target note: `policy.rs` and `profile_runtime.rs` contain `cfg(target_os = "linux")` blocks, so both Unix gates were required and were run.

---

_Fixed: 2026-10-15_
_Fixer: Claude (gsd-code-fixer)_
_Iteration: 1_

## Orchestrator re-run (main tree after fast-forward to 22d92765)

Re-run independently by the orchestrator, not the fixer:
- `cargo fmt --all -- --check`: exit 0
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: exit 0
- `cargo test -p nono-sandbox-proxy --lib`: exit 0, 418 passed
- `cargo test -p nono-sandbox-proxy --test payload_surface_scan`: exit 0, 4 passed
- `cargo test -p nono-sandbox-cli --bin nono -- policy:: profile_runtime:: package_cmd:: query_ext::`: exit 0, 172 passed
