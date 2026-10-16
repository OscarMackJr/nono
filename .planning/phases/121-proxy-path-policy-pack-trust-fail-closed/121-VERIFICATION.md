---
phase: 121-proxy-path-policy-pack-trust-fail-closed
verified: 2026-10-15T00:00:00Z
status: human_needed
score: 4/4 roadmap success criteria; 55/55 plan must-haves (52 verified, 3 passed via override)
overrides_applied: 3
overrides:
  - must_have: "D-21: handler-level behavior tests drive handle_spiffe_route and handle_spiffe_assertion_credential and show a mismatched forward path is denied, so deleting the helper CALL from a handler also turns a behavior test red"
    reason: "No SpiffeJwtSource test seam exists. Call deletion at both SPIFFE sites is pinned structurally (spiffe_handlers_call_their_gate_before_check_host_and_mint, wr01_structural_all_upstream_parses_are_gated; perturbation rows 12b/13b red); the gate logic inside each per-site helper is pinned behaviorally (rows 12a/13a)."
    accepted_by: "operator (Oscar Mack Jr), recorded in 121-PERTURBATION-EVIDENCE.md"
    accepted_at: "2026-10-15T00:00:00Z"
  - must_have: "D-21: http_scheme_gate at both SPIFFE sites has a handler-level behavior test so perturbation row 17 can go red"
    reason: "Same missing seam. Closed structurally by spiffe_handlers_scheme_gate_parsed_scheme_before_mint (commit 709c85e6), re-perturbed red for both handlers, the missing refusal return, and a shadowed scheme binding; http_scheme_gate itself is pinned by the s2p_* helper tests."
    accepted_by: "operator (Oscar Mack Jr), recorded in 121-PERTURBATION-EVIDENCE.md"
    accepted_at: "2026-10-15T00:00:00Z"
  - must_have: "D-22: a credential containing `/` is NOT rejected outright, so a base64 token such as `abc/def+ghi==` still loads"
    reason: "Superseded by operator decision during the code-review fix (CR-01, commit b696acd1): any '/' in a url_path credential is refused at load, because with '/' allowed the forwarded path could diverge from the evaluated path in url_path mode. The stricter rule is the fail-closed choice."
    accepted_by: "operator (Oscar Mack Jr), recorded in 121-REVIEW-FIX.md"
    accepted_at: "2026-10-15T00:00:00Z"
human_verification:
  - test: "Confirm or change the #983 row in 121-UPST13-DISPOSITION.md (currently 'PROPOSED SKIP (fork-preserve), awaiting operator confirmation')"
    expected: "Operator records a final disposition for #983"
    why_human: "Disposition is an operator decision by design (CONTEXT, Claude's Discretion); the verifier cannot decide it"
  - test: "Decide the design for review finding WR-03 (pack profile bytes parsed before pack verification; pack hook scripts re-read after verification; install_profile_hooks copies hooks on --dry-run without pack verification)"
    expected: "A chosen design (carry digests of parsed bytes, or verify-then-parse from verified bytes, plus a verify-then-load model for hooks) scheduled as follow-up, and the 121-01-SUMMARY 'the loaded file is one read' sentence corrected"
    why_human: "Skipped by the fixer as architectural; two incompatible designs; needs an operator decision"
  - test: "Manual UAT of the signed-pack positive path: `nono pull <signed ref> --force`, then run a profile that uses the pack (and, if the pack ships a Groups artifact, check its groups are merged)"
    expected: "Clean load with real Sigstore verification; pack groups appear; no PackageVerification error"
    why_human: "No signed-pack fixture exists; all automated tests stub the bundle and stop at the Sigstore stage. This is also the only coverage of the production-only load_embedded_policy -> load_package_groups call (cfg(not(test)) after WR-04)"
---

# Phase 121: Proxy Path-Policy + Pack-Trust Fail-Closed Verification Report

**Phase Goal:** An installed pack cannot skip signer verification; the shipped endpoint-policy fixes are locked in by a consolidated regression suite; and the 12 uncovered upstream commits each have a recorded disposition.
**Verified:** 2026-10-15 (HEAD 44570dcd)
**Status:** human_needed
**Re-verification:** No, initial verification

Method: every truth below was checked against the source at HEAD, not against SUMMARY text. Executor and fixer self-checks were treated as claims and spot-checked. No source perturbation was performed by this verifier (read-only); the existing perturbation evidence was assessed for adequacy instead.

## Goal Achievement

### Roadmap Success Criteria

| # | Success criterion | Status | Evidence |
|---|---|---|---|
| 1 | A bundle entry with an unresolvable `installed_path` fails `verify_stored_bundles`, proven by a test that fails on the pre-change fork | VERIFIED | `crates/nono-cli/src/profile_runtime.rs:573-579` returns `PackageVerification` "points at a missing path ... nono pull <ref> --force". Pre-change base `633d0352` had `if !artifact_path.exists() { continue; }` at the same site (confirmed with `git show 633d0352:...`). Test `verify_stored_bundles_rejects_entry_with_unresolvable_installed_path` (`:1660`) asserts the missing-path text, so it cannot pass on the pre-change `continue`. RED recorded at `bdd152f3`; perturbation P1 (error replaced by `continue`) turns it red. |
| 2 | One regression suite across BOTH `CompiledEndpointRules::is_allowed` and `CompiledEndpointPolicy::evaluate`; follow-ups closed or dispositioned | VERIFIED | `crates/nono-proxy/src/config/endpoint_regression.rs` (616 lines, declared `config.rs:1858`, `use super::*`, no API widening). Literal-verdict loops on both evaluators (`:212`, `:227`) plus an agreement loop (`:264`); `corpus()` guarded `>= 30` rows; WR-04 quirk atoms present (`%2e`, `%2E`, `.%2e`, `%2f`, `\`, `;`, `%00`, `%FF`, `...`); gate rows checked against the real `url` crate (`:598`). Follow-ups: WR-04 oracle deleted (no `wr01_segments`/`wr01_corpus`/differential oracle left); WR-05/I-4 timing assertions gone (no `elapsed <`, no negative 500 ms window); I-3 fails unless `NONO_TEST_SKIP_IPV6` is set (`reverse.rs:6579-6588`); WR-C encoded-phantom needles (`reverse.rs:5553-5554`, url_path request `:5618`); WR-D no-leak tests in oauth2 (`wr02_*`, `oauth2.rs:968-1092`), SPIFFE audit path, header/basic_auth/require_auth (`reverse.rs:5762-5804`); WR-03 load-time validation (`config.rs:1118-1155`, `credential.rs:567-598`). Handler-level SPIFFE tests are an accepted residual (override). |
| 3 | 12-commit Uncovered-Window table with a disposition per commit (#1538 DEFER (operator), #1525 SKIP on Windows) | VERIFIED | `121-UPST13-DISPOSITION.md`: exactly 12 rows, each with a disposition; #1538 DEFER, #1525 SKIP on Windows, #1428/#1392/#1497 -> NETH-05, #1254 -> APPR-03. Symbol-level spot-check by this verifier matched the table for 17 identifiers (e.g. `parse_allow_endpoint_arg`, `recv_raw_fd_number`, `V9FS_MAGIC`, `UpstreamPool`, `PinnedResolver` present; `host_allowlist_active`, `RouteRateLimiter`, `validate_proxy_conflicts`, `AuditIngestEnvelope`, `load_capability_decisions`, `request_approval_with_relay_paused`, `pool_forward` absent). #983 is PROPOSED SKIP pending operator (human item). |
| 4 | Gates green: fmt, workspace clippy `-D warnings -D clippy::unwrap_used`, tests run >= 1 per selector | VERIFIED | Orchestrator on HEAD: fmt exit 0, workspace clippy `--all-targets` exit 0, linux-gnu cross clippy exit 0, apple-darwin zigbuild clippy exit 0, proxy lib 418 passed, payload_surface_scan 4 passed, CLI policy/profile_runtime/package_cmd/query_ext 172 passed. This verifier re-ran: pack-trust selector `running 26 tests ... 26 passed`; proxy corpus/CR-01/WR-01/WR-03/SPIFFE-gate selector `running 30 tests ... 30 passed`. Full CLI bin failures match the documented Windows baseline plus known flakes. |

### Plan must-haves (summary)

| Plan | Truths | Status | Notes |
|---|---|---|---|
| 01 pack trust | 9 | 9 VERIFIED | Pre-pass 1 (`:481-521`: duplicate, not-in-lockfile, uncovered lock key, required `package.json`) and pre-pass 2 (`:523-638`: path safety before existence, existence, installer-mapped binding, digest vs entry and vs lockfile on one read) complete before any `load_bundle_from_str`/`verify_bundle` (`:640+`). Sigstore verifies `item.artifact_bytes`, the same bytes hashed. All new failures are `PackageVerification`. |
| 02 corpus | 5 | 5 VERIFIED | See SC2. |
| 03 reverse.rs hardening | 6 | 6 VERIFIED | Oracle removed; `wr01_resolve_upstream_target_behavior_literal_rows`, `s2p_is_local_only_target_literal_rows` present; IPv6 fail-not-skip; phantom needles. |
| 04 SPIFFE seams | 6 | 4 VERIFIED, 2 PASSED (override) | Per-site helpers `spiffe_route_forward_gate` (`reverse.rs:1677`) and `spiffe_assertion_forward_gate` (`:1701`) are private, called after auth and before `check_host` and the mint (`:670`, `:1028`); helper behavior tests exist (`:6009-6024`). Handler-level tests not written (override). |
| 05 oauth2 seam | 3 | 3 VERIFIED | `exchange_jwt_assertion` delegates to `exchange_assertion_for_token` (`oauth2.rs:611-630`); no-secret tests per error site. |
| 06 WR-03 load-time | 5 | 4 VERIFIED, 1 PASSED (override) | Template check requires leading `/` and rejects path-shaping atoms; credential probe rejects `/`, `?`, `@`, ambiguity, dot segment, added empty segment; error never contains the credential (`cr01_...`, `wr03_load_error_never_contains_credential`). The "allow `/`" truth was superseded by the stricter CR-01 rule (override). |
| 07 groups.json trust | 4 | 4 VERIFIED | `policy.rs:1483-1558`: lockfile errors propagate (no `Err(_) => return Ok(())`); Groups artifact found by type via the installer mapping; must be a lockfile key; `verify_pack_trust` before reading; bytes parsed are the bytes re-hashed. Tests call `load_package_groups` on a fresh policy. |
| 08 disposition table | 5 | 5 VERIFIED | See SC3. |
| 09 proxy perturbation | 6 | 6 VERIFIED | Rows 1-23 recorded with red test names and restore proof; non-behavioral rows are the accepted SPIFFE residuals. |
| 10 pack-trust perturbation, D-19, gates | 6 | 6 VERIFIED | P1-P14 recorded; P5 and P8 gaps closed with tests (`5d46f43e`) before redo; P11 re-hash is an accepted defense-in-depth residual (the control it backs is itself pinned by P9/P10). D-19 status check recorded by the executor (not re-run here). |

### Required Artifacts

| Artifact | Status | Details |
|---|---|---|
| `crates/nono-cli/src/profile_runtime.rs` | VERIFIED | Substantive (`verify_pack_trust`, `read_pack_layout`, two-pass `verify_stored_bundles`); wired from `verify_profile_packs` (`:193`, called at `:1033`) and from `policy.rs:1521`. |
| `crates/nono-cli/src/policy.rs` | VERIFIED | `load_package_groups` wired from `load_embedded_policy` (`:1462`, production builds only, `#[cfg(not(test))]` since WR-04). |
| `crates/nono-proxy/src/config/endpoint_regression.rs` | VERIFIED | Test module, 616 lines, compiled and run (15+ tests). |
| `crates/nono-proxy/src/config.rs` | VERIFIED | `validate_url_path_templates` called from `RouteConfig::validate` for url_path (`:1075-1081`); `RouteStore::load` calls `route.validate()` (`route.rs:200`). |
| `crates/nono-proxy/src/credential.rs` | VERIFIED | `validate_substituted_url_path` called from `CredentialStore::load` for url_path (`:292-300`). |
| `crates/nono-proxy/src/reverse.rs` | VERIFIED | Gate at all three forwarding sites via `resolve_upstream_target` (`:378`, helpers `:1686`, `:1710`); structural scan `wr01_structural_all_upstream_parses_are_gated` updated for the helpers. |
| `crates/nono-proxy/src/oauth2.rs` | VERIFIED | Post-fetch seam plus no-secret tests. |
| `121-UPST13-DISPOSITION.md` | VERIFIED | 12 rows. |
| `121-PERTURBATION-EVIDENCE.md` | VERIFIED | Proxy rows 1-23, pack rows P1-P14, gates, D-19, manual UAT. |

### Key Link Verification

| From | To | Via | Status |
|---|---|---|---|
| `verify_profile_packs` | `verify_pack_trust` -> `verify_stored_bundles` | passes `&locked_pkg.artifacts` and the layout | WIRED |
| `load_package_groups` | `profile_runtime::verify_pack_trust` | crate-internal call before reading groups bytes | WIRED |
| `load_embedded_policy` | `load_package_groups` | production-only call | WIRED (not unit-tested by design after WR-04; covered by manual UAT item) |
| `handle_reverse_proxy` / `handle_spiffe_route` / `handle_spiffe_assertion_credential` | `resolve_upstream_target` | direct call / per-site helper | WIRED |
| `CredentialStore::load` | `path_is_ambiguous` | substituted-credential probe | WIRED |
| `endpoint_regression.rs` | `is_allowed` / `evaluate` / `forward_path_matches_policy` | `use super::*` | WIRED |

### Data-Flow Trace (Level 4)

Not applicable: no rendering artifacts. The relevant data flow (bytes read -> hashed -> Sigstore-verified) was traced in `verify_stored_bundles`: one `std::fs::read` per entry (`:606`), or the layout's manifest bytes for `package.json` (`:604`), feeds both digest comparisons and `verify_bundle`.

### Perturbation evidence adequacy

- Proxy (rows 1-23): adequate. Every shipped control has at least one red test. The per-row selector ran 205 or 415 tests (no zero-test false green). Each row has a clean-tree preflight and post-restore proof.
- Pack trust (P1-P14): adequate. P5 and P8 first went green, and that was treated as a blocker: two tests were added in their own commit and the rows were redone. P13 (ordering) and P14 (order independence) cover the pre-pass structure, not only individual checks.
- Review-fix (CR-01, WR-01, WR-02, WR-04): RED-before-fix plus a per-fix perturbation is recorded. This verifier spot-checked the resulting code (`credential.rs:572-579` '/' refusal, `config.rs:1138-1142` leading '/', `profile_runtime.rs:585-599` installer-mapped binding, `policy.rs:1459-1462` cfg gate) and re-ran the affected selectors (all green, at least one test each).
- Accepted residuals (not gaps): SPIFFE handler call deletion and scheme-gate call are structural-only (no `SpiffeJwtSource` seam); P11 and W2i are untestable races (defense in depth); the WR-04 RED is deterministic only on a cold cache.

### Requirements Coverage

| Requirement | Source plans | Status | Evidence |
|---|---|---|---|
| UPSEC-01 | 01, 07, 10 | SATISFIED | SC1; coverage invariant, binding, groups trust; P1-P14 |
| UPSEC-02 | 02, 03, 04, 05, 06, 09 | SATISFIED | SC2; rows 1-23; SPIFFE handler-level residual accepted |
| UPSEC-03 | 08 | SATISFIED (one row pending operator confirmation) | SC3 |

No orphaned requirements: REQUIREMENTS.md maps only UPSEC-01..03 to Phase 121, and every plan claims at least one of them.

### Anti-Patterns Found

| File | Line | Pattern | Severity | Impact |
|---|---|---|---|---|
| (phase diff `633d0352..HEAD`, 10 files under `crates/`) | n/a | TBD / FIXME / XXX / TODO / HACK / `todo!` / `unimplemented!` | none found | n/a |
| `crates/nono-cli/src/profile_runtime.rs` | 468-479, 488-492, 563-567, 668-671 | trust-bundle content failures still use `PackageInstall` (review IN-04) | Info | Fails closed either way; variant inconsistency only |
| `crates/nono-proxy/src/oauth2.rs` | ~1053 | no-leak tests satisfy the non-empty-capture guard with a synthetic event (review IN-02) | Info | Real events are still captured; the guard itself proves little |
| `crates/nono-proxy/src/reverse.rs` | ~5171 | structural scan picks the enclosing fn with `rfind("\nasync fn ")` (review IN-03) | Info | Some placements could evade the structural pin; behavior tests still cover the helpers |
| `crates/nono-cli/src/policy.rs` | 1459-1462 | production call guarded by `#[cfg(not(test))]` | Info | Intentional (WR-04); no unit test exercises the call itself |

Behavior change worth noting for release notes: a `url_path` credential containing `/` (for example standard base64) now refuses to load; the error names base64url or `inject_mode 'header'` as the remedy.

### Behavioral Spot-Checks

| Behavior | Command | Result | Status |
|---|---|---|---|
| Pack-trust negative tests and groups trust | `cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_ policy::tests::load_package_groups_ policy::tests::load_embedded_policy_does_not` | running 26, 26 passed | PASS |
| Corpus, CR-01, WR-01, WR-03, SPIFFE gate tests | `cargo test -p nono-sandbox-proxy --lib -- config::endpoint_regression credential::tests::cr01 credential::tests::wr03 config::tests::wr01_url_path config::tests::wr03 spiffe_gate_tests` | running 30, 30 passed | PASS |

### Probe Execution

Step 7c: no `scripts/*/tests/probe-*.sh` is declared by any phase plan; not applicable.

### Human Verification Required

1. **#983 disposition.** Test: confirm or change the PROPOSED SKIP row in `121-UPST13-DISPOSITION.md`. Expected: a final operator disposition. Why human: an operator decision by design.
2. **WR-03 design decision.** Test: choose how pack profile bytes get bound to the verified bytes (digest carried on `Profile`, or verify-then-parse), together with the hook re-read window and the `--dry-run` hook copy from an unverified pack. Correct the "loaded file is one read" sentence in `121-01-SUMMARY.md` in the same change. Expected: a scheduled follow-up. Why human: architectural; skipped by the fixer pending operator design.
3. **Signed-pack positive path (manual UAT).** Test: `nono pull <signed ref> --force`, then run a profile using the pack; if it ships a Groups artifact, check the groups merge. Expected: a clean load under real Sigstore verification. Why human: no signed fixture, and the production-only `load_embedded_policy -> load_package_groups` call is otherwise unexercised.

The push hold restated in the evidence file (D-19) is unchanged by this verification. This phase never pushed and this report is not pushed.

### Gaps Summary

No blocking gaps. All four roadmap success criteria are met in code, and every plan must-have is verified or covered by a recorded operator override. The perturbation evidence is adequate: every control has at least one red test, except the accepted residuals. The pack-trust loader fails closed on every shape tested. The one class the phase does not close is the window in which the pack profile is parsed (and hooks are re-read) outside the verified-bytes binding. That class predates the phase and is held for an operator design decision (human item 2). It is not counted as a gap against the roadmap criteria, which concern `verify_stored_bundles` and the regression suite.

---

_Verified: 2026-10-15_
_Verifier: Claude (gsd-verifier)_
