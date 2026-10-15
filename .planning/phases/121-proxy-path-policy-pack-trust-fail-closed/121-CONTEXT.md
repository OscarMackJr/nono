# Phase 121: Proxy Path-Policy + Pack-Trust Fail-Closed - Context

**Gathered:** 2026-10-15
**Status:** Ready for planning

<domain>
## Phase Boundary

Phase 121 delivers three things:

1. **UPSEC-01:** Installed-pack trust verification fails closed. The GHSA-6542 hole and the rest of its class are closed: no artifact can load without its signer having been verified.
2. **UPSEC-02:** The endpoint-policy and proxy fixes already shipped by quick tasks 261014-lgu, -mrh, -ovs, -q93 and -s2p are locked in by one consolidated regression suite. The seven open test-strength follow-ups are closed (none are only dispositioned; see D-12..D-16).
3. **UPSEC-03:** The 12-commit Uncovered-Window disposition table exists as an audit artifact.

GHSA-8r33 and #1828 code fixes are already shipped. They are not re-implemented here; 121 only adds regression coverage for them.

</domain>

<decisions>
## Implementation Decisions

### UPSEC-01: pack-trust fail-closed (GHSA-6542 and its class)
- **D-01:** Fix the whole skip-class, not only the advisory line. Each of the following holes gets its own test, and each test MUST fail on the pre-change fork:
  - (a) **Upstream port.** `profile_runtime.rs:321-323` currently does `if !artifact_path.exists() { continue; }`. It becomes an error.
  - (b) **Coverage invariant.** Today `verify_stored_bundles` iterates only the bundle's own entries. A lockfile artifact with no bundle entry is never signer-verified, and a bundle file containing `[]` passes. Fix: every artifact in `locked_pkg.artifacts` must have exactly one bundle entry, and that entry must be signer-verified.
  - (c) **Same-file binding.** The hash loop (`:156-216`) checks `install_dir.join(artifact_name)`, but the signer check (`:318-325`) reads `install_dir.join(installed_path)`. These can be different files. Fix: the SHA256 check and the Sigstore check must be bound to the same file on disk. Research must work out which path the runtime actually loads and bind both checks to that one.
- **D-02:** A bundle entry whose artifact is not in the lockfile is **rejected**. The bundle and the lockfile must describe the same artifact set. The error tells the user to reinstall with `nono pull <ref> --force`.
- **D-03:** Error shape for the missing-path case:
  - Keep upstream's message text: "points at a missing path ... reinstall with nono pull --force".
  - Use the fork's `NonoError::PackageVerification { package, reason }` variant, as the bundle-missing and signer-missing sites at `:224` and `:237` already do.
  - Use `PackageVerification` for the new D-01(b)/(c) and D-02 errors as well, so every trust failure in this path has one type.
  - Existing `PackageInstall` sites inside `verify_stored_bundles` may be left alone, unless the planner finds a test that depends on the type.
- **D-04:** Keep upstream's test name `verify_stored_bundles_rejects_entry_with_unresolvable_installed_path` for hole (a), so future syncs diff cleanly. Name the sibling tests in the same style.

### UPSEC-02: consolidated endpoint-policy regression suite
- **D-05:** One shared corpus of rows `(rule set, method, raw request target, expected verdict)`.
  - Run it in a loop against BOTH `CompiledEndpointRules::is_allowed` (`config.rs:1232`) and `CompiledEndpointPolicy::evaluate` (`config.rs:1327`).
  - Also assert that the two evaluators agree on every row.
  - A new case added once is covered for both by construction. This is the cross-mirror classification rule from the P117 lesson.
- **D-06:** Location: an in-crate `#[cfg(test)]` module, reached from `crates/nono-proxy/src/config.rs`, in a dedicated sibling file (e.g. `mod endpoint_regression`) rather than added to the existing `mod tests` at `:1776`. `normalize_path` (`:1478`) and `forward_path_matches_policy` (`:1572`) are `pub(crate)`. Do NOT widen the public API to reach them.
- **D-07:** WR-04: delete the re-implemented "independent oracle" (`reverse.rs:4980` and around `:5055`). Each corpus row carries a literal expected verdict, written by hand from RFC 3986 reasoning.
  - Add the quirk atoms WR-04 lists as missing: `%2e`, `%2E`, `.%2e`, `%2f`, `\`, `;`, `%00`, `%FF`, `...`.
  - Escape cases must no longer skip verdict checking.
- **D-08:** The corpus covers every shipped fix:
  - GHSA-8r33 normalization
  - #1828 (`*` stops at `/`)
  - above-root `..` deny
  - fragment in the request target
  - empty path segments
  - the forward-path equality gate at all 3 forwarding sites
  - loopback-only plaintext `http://` upstreams (-s2p)
- **D-09:** Proof that the tests have teeth: a **perturbation proof per fix**.
  - For each 261014 fix: revert it in a scratch edit, run the suite, record which corpus rows go red, then restore with git.
  - The evidence goes in the phase VERIFICATION file.
  - Every fix must turn at least one row red. A fix that turns nothing red is a suite gap, and is a blocker.
- **D-10:** Perturbation runs are sequential. Nothing else may edit `crates/` while a perturb-and-restore runs, because the restore reverts uncommitted edits (lesson from 261014-q93).

### UPSEC-02: follow-up triage (all closed in 121)
- **D-11:** **WR-03, fix.** In url_path mode, a credential or `path_replacement` containing a traversal, encoded-slash, or other path-shaping sequence is rejected at load time, using the same atom list as D-07. This is fail-closed config validation, so the proxy refuses to start rather than redirect.
- **D-12:** **WR-05 and I-4: replace timing checks with direct evidence.**
  - Drop the 500 ms "nothing connected" window and the `elapsed < 2s` assertions.
  - Instead, assert that the upstream test listener recorded zero accepts after the proxy returned its refusal, and assert on the refusal text or status.
- **D-13:** **I-3, fail.** `s2p_e2e_http_ipv6_loopback_route` FAILS when `[::1]` cannot be bound, unless an explicit opt-out env var is set (e.g. `NONO_TEST_SKIP_IPV6=1`). With the opt-out, it prints a loud `SKIPPED` line. A pass that ran no assertions is not allowed.
- **D-14:** **WR-C, close.** Add `pct_all(PHANTOM, true/false)` needles to `assert_run_clean`, plus one url_path request carrying an encoded phantom.
- **D-15:** **WR-D, close.** Add one test per listed error site, each asserting that no secret appears in the error text or audit output:
  - `exchange_jwt_assertion` (`oauth2.rs:611`+)
  - the SPIFFE handlers' `RedactedTarget` audit paths
  - the header, basic_auth and require_auth failure paths

### UPSEC-03: 12-commit table
- **D-16:** The dispositions are already decided (the review doc's "Section 7 resolutions"; ROADMAP Phase 121):
  - #1538: DEFER (operator)
  - #1525: SKIP on Windows
  - #1428, #1392, #1497: go to NETH-05 (Phase 122)
  - #1254: goes to APPR-03 (Phase 125)
  - The planner re-verifies every row at symbol level, including the PARTIAL rows #1127, #983 and #1210, and must not rely on files merely existing.
  - The table goes in the phase directory.

### Disclosure hygiene (push hold active)
- **D-17:** Every 121 artifact (test names, code comments, plans, summaries, verification, commit messages) describes only the FORK's behavior, e.g. "rejects a fragment in the request target" or "rejects an empty path segment". It contains:
  - no claims about upstream's exposure
  - no reference to any unpublished upstream advisory
  - no exploit narrative

  The goal is that 121's own output can be pushed as soon as the pre-existing hold lines are resolved.
- **D-18:** 121 does NOT scrub the existing push-hold lines (STATE.md, the 261014-lgu REVIEW, the 261014-mrh PLAN). Wait for the upstream response.
- **D-19:** Phase verification adds a read-only status check: run `gh api` on the advisory recorded in the local-only `.private/upstream-disclosure-fragment/` directory, record its state, and restate the push hold. The phase never pushes. Note that `.private/` paths are not copied into public artifacts beyond this pointer.

### Post-research decisions (operator, 2026-10-15)
- **D-20:** **groups.json is folded into UPSEC-01.** `load_package_groups` (`policy.rs`) must not merge a pack's `groups.json` unless that exact file has passed the same trust check as other artifacts: SHA256 against the lockfile and a Sigstore signer check, both bound to the same on-disk file (D-01(c)). If any check fails, loading fails closed with `PackageVerification` and the reinstall hint. Its test MUST fail on the pre-change fork.
- **D-21:** **Build a test seam for gate sites 2 and 3.** `handle_spiffe_route` and `handle_spiffe_assertion_credential` each get a test seam, so that reverting the forward-path gate (`resolve_upstream_target`) at that site turns a *behavior* test red. A structural "the call is present" check alone is not enough evidence for D-09 at any of the 3 sites. The seam MUST NOT add a production code path that bypasses SPIFFE auth.
- **D-22:** **WR-03 rule = check the substituted path.** At load time, substitute the credential into `path_replacement` and reject the route if:
  - the substituted path is ambiguous under the D-07 atom list (`path_is_ambiguous`), or
  - the credential introduces a segment that is empty, `.` or `..` (for example, a credential that starts or ends with `/`).

  A credential containing `/` is otherwise allowed, so base64 tokens such as `abc/def+ghi==` still load. The error names the route and the atom class only, never the credential value. *(Reworded 2026-10-15 at operator direction to match plan 121-06. The earlier wording, "reject if the substitution adds a new path segment", contradicted allowing `/`.)*
- **D-23:** **The `package.json` bundle entry is required (fail closed).** The coverage invariant (D-01(b)) treats `package.json` like every other artifact. Older installs without that entry fail with the `nono pull <ref> --force` hint.

### Claude's Discretion
- Positive-path proof: there is no fixture for a genuinely signed pack. Accept the gap and record it in VERIFICATION as a manual-UAT item.
- `query_ext.rs` diagnostic matcher: add one small test that `*` stops at `/` (cheap mirror coverage), if it fits a plan naturally.
- #983 in the UPSEC-03 table: record it as PROPOSED SKIP (fork-preserve), clearly flagged for operator confirmation, not as decided.
- Exact corpus row format and the helper names.
- The mechanism behind D-12's accept counting.
- Whether D-01(a)/(b)/(c) and D-02 land as one plan or split by hole.
- Plan count, wave layout and order. The 6542 work and the proxy suite touch disjoint crates, so they can run in parallel; anything that perturbs must stay sequential with respect to `crates/`.

</decisions>

<canonical_refs>
## Canonical References

**Downstream agents MUST read these before planning or implementing.**

### Scope and requirements
- `.planning/ROADMAP.md` § "Phase 121: Proxy Path-Policy + Pack-Trust Fail-Closed": goal and 4 success criteria
- `.planning/REQUIREMENTS.md` § "Proxy Path-Policy + Pack-Trust Fail-Closed (UPSEC)": UPSEC-01..03
- `.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md`:
  - § "GHSA-6542-g6qc-gj95": evidence and upstream fix `fb450213`
  - § "2.B Uncovered-Window Finding": the 12-commit table input
  - § "Section 7 resolutions (operator, 2026-10-15)": the locked dispositions
- `.planning/phases/116-tool-sandbox-divergence-audit-disposition-adr/116-DIVERGENCE-LEDGER.md` § "Uncovered-Window Finding": origin of the 12 commits

### Shipped fixes and their open follow-ups
- `.planning/quick/261014-lgu-fix-ghsa-8r33-proxy-endpoint-path-normal/`: GHSA-8r33 normalization and #1828
- `.planning/quick/261014-mrh-proxy-forwarded-path-equality-gate-wr-01/`: forward-path equality gate; `261014-mrh-REVIEW.md` holds WR-03, WR-04 and WR-05
- `.planning/quick/261014-ovs-redact-credentials-from-proxy-logs-and-e/`: `261014-ovs-REVIEW.md` holds WR-C and WR-D
- `.planning/quick/261014-q93-redact-debug-impls-and-harden-strip-user/`: Debug redaction
- `.planning/quick/261014-s2p-loopback-only-plaintext-http-upstreams-i/`: `261014-s2p-REVIEW.md` holds I-3 and I-4

### Process rules
- `CLAUDE.md`: fail-secure; `PackageVerification` errors; no `.unwrap()`; DCO sign-off
- `.planning/templates/cross-target-verify-checklist.md`: only needed if a plan touches cfg-gated Unix code. 121's files are expected to be platform-neutral; confirm this per plan.

</canonical_refs>

<code_context>
## Existing Code Insights

### Reusable Assets
- `validate_bundle_relative_path` (`crates/nono-cli/src/profile_runtime.rs:409`+): already rejects traversal in `installed_path`. Keep it in the path before the new existence and coverage checks.
- `forward_path_matches_policy` (`crates/nono-proxy/src/config.rs:1572`) and its existing tests (`:2992-3047`): seed rows for the corpus.
- `assert_run_clean` and `pct_all` (the ovs test helpers): extend these for WR-C rather than adding a parallel helper.

### Established Patterns
- `verify_profile_packs` (`profile_runtime.rs:~120-248`) already fails hard on a missing lockfile entry, a missing artifact, a missing bundle, or a missing signer pin. The new checks follow the same shape: `PackageVerification` plus a reinstall hint.
- Signer comparison uses `canonical_signer` (strips `@ref`). Do not change the pinning semantics.

### Integration Points
- `verify_stored_bundles` has a single caller (`profile_runtime.rs:244`), so the coverage invariant can take `&locked_pkg.artifacts` as a new parameter.
- Proxy forwarding sites that use the equality gate include `reverse.rs:1657`. The suite must cover all 3 sites named in UPSEC-02. Locate them by symbol, not by line number.

</code_context>

<specifics>
## Specific Ideas

- Test selectors must resolve to real package names (`nono-sandbox-cli`, `nono-sandbox-proxy`) and must be shown to run at least one test. A wrong selector passes with 0 tests run.
- `make` is not installed on this host. Run the gates as direct cargo commands: `cargo fmt --all -- --check`, workspace clippy `-D warnings -D clippy::unwrap_used`, and the tests.
- Never treat an executor's self-check as security evidence. The D-09 perturbation proof and the code-review gate are the evidence.

</specifics>

<deferred>
## Deferred Ideas

- Scrubbing the existing push-hold lines: deferred until upstream responds (D-18).
- A proptest or `url`-crate differential layer on top of the corpus: considered and not chosen. Literal verdicts are the primary check (D-07). Possible later hardening.

### Reviewed Todos (not folded)
- `20260816-ci-gates-outlived-their-scope.md` (libdbus, the Phase 102 rename tail, the floating toolchain): a CI-tooling matter, not proxy or pack-trust scope. It belongs with the v3.5 red-CI gate.
- `20260611-msi-vcredist-prereq.md`, `20260611-poc-cert-broker-clean-host.md`: weak keyword matches; they belong to v3.5 packaging and clean-host work.

</deferred>

---

*Phase: 121-proxy-path-policy-pack-trust-fail-closed*
*Context gathered: 2026-10-15*
