# Phase 121: Proxy Path-Policy + Pack-Trust Fail-Closed - Research

**Researched:** 2026-10-15
**Domain:** Rust; pack trust verification (`nono-sandbox-cli`), L7 endpoint-policy proxy (`nono-sandbox-proxy`), audit table
**Confidence:** HIGH for code locations and test seams (all read in this session); MEDIUM for the D-01(c) binding rule and the D-12 deterministic-accept mechanism (derived from code, not run); MEDIUM for the UPSEC-03 dispositions outside D-16.

<user_constraints>
## User Constraints (from CONTEXT.md)

### Locked Decisions
- **D-01:** Fix the whole skip-class, not only the advisory line. Each hole gets its own test, and each test MUST fail on the pre-change fork:
  - (a) Upstream port. `profile_runtime.rs:321-323` currently does `if !artifact_path.exists() { continue; }`. It becomes an error.
  - (b) Coverage invariant. Today `verify_stored_bundles` iterates only the bundle's own entries. A lockfile artifact with no bundle entry is never signer-verified, and a bundle file containing `[]` passes. Fix: every artifact in `locked_pkg.artifacts` must have exactly one bundle entry, and that entry must be signer-verified.
  - (c) Same-file binding. The hash loop (`:156-216`) checks `install_dir.join(artifact_name)`, but the signer check (`:318-325`) reads `install_dir.join(installed_path)`. Fix: the SHA256 check and the Sigstore check must be bound to the same file on disk. Research must work out which path the runtime actually loads and bind both checks to that one.
- **D-02:** A bundle entry whose artifact is not in the lockfile is rejected. Error tells the user to reinstall with `nono pull <ref> --force`.
- **D-03:** Keep upstream's message text "points at a missing path ... reinstall with nono pull --force". Use `NonoError::PackageVerification { package, reason }` for the new D-01(a)/(b)/(c) and D-02 errors. Existing `PackageInstall` sites inside `verify_stored_bundles` may be left alone unless a test depends on the type.
- **D-04:** Keep upstream's test name `verify_stored_bundles_rejects_entry_with_unresolvable_installed_path` for hole (a). Name sibling tests in the same style.
- **D-05:** One shared corpus of rows `(rule set, method, raw request target, expected verdict)`, run against BOTH `CompiledEndpointRules::is_allowed` and `CompiledEndpointPolicy::evaluate`, plus an agreement assertion on every row.
- **D-06:** In-crate `#[cfg(test)]` module reached from `crates/nono-proxy/src/config.rs`, in a dedicated sibling file (e.g. `mod endpoint_regression`), not added to the existing `mod tests`. Do NOT widen the public API.
- **D-07:** WR-04: delete the re-implemented "independent oracle". Each corpus row carries a literal expected verdict written by hand from RFC 3986 reasoning. Add atoms `%2e`, `%2E`, `.%2e`, `%2f`, `\`, `;`, `%00`, `%FF`, `...`. Escape cases must no longer skip verdict checking.
- **D-08:** Corpus covers every shipped fix: GHSA-8r33 normalization, #1828 (`*` stops at `/`), above-root `..` deny, fragment in request target, empty path segments, the forward-path equality gate at all 3 forwarding sites, loopback-only plaintext `http://` upstreams (-s2p).
- **D-09:** Perturbation proof per fix: revert in a scratch edit, run suite, record which rows go red, restore with git. Evidence goes in the phase VERIFICATION file. Every fix must turn at least one row red; a fix that turns nothing red is a blocker.
- **D-10:** Perturbation runs are sequential. Nothing else may edit `crates/` while a perturb-and-restore runs.
- **D-11:** WR-03, fix. In url_path mode, a credential or `path_replacement` containing a traversal, encoded-slash, or other path-shaping sequence is rejected at load time, using the same atom list as D-07. Fail-closed config validation: the proxy refuses to start.
- **D-12:** WR-05 and I-4: replace timing checks with direct evidence. Drop the 500 ms window and the `elapsed < 2s` assertions; assert the upstream test listener recorded zero accepts after the proxy returned its refusal, and assert on the refusal text or status.
- **D-13:** I-3, fail. `s2p_e2e_http_ipv6_loopback_route` FAILS when `[::1]` cannot be bound unless an explicit opt-out env var is set (e.g. `NONO_TEST_SKIP_IPV6=1`); with the opt-out it prints a loud `SKIPPED` line.
- **D-14:** WR-C, close. Add `pct_all(PHANTOM, true/false)` needles to `assert_run_clean`, plus one url_path request carrying an encoded phantom.
- **D-15:** WR-D, close. One test per listed error site asserting no secret in error text or audit output: `exchange_jwt_assertion`, the SPIFFE handlers' `RedactedTarget` audit paths, the header / basic_auth / require_auth failure paths.
- **D-16:** Dispositions already decided: #1538 DEFER (operator); #1525 SKIP on Windows; #1428, #1392, #1497 go to NETH-05 (Phase 122); #1254 goes to APPR-03 (Phase 125). The planner re-verifies every row at symbol level, including PARTIAL rows #1127, #983, #1210. Table goes in the phase directory.
- **D-17:** Every 121 artifact describes only the FORK's behavior. No claims about upstream's exposure, no reference to any unpublished upstream advisory, no exploit narrative.
- **D-18:** 121 does NOT scrub existing push-hold lines.
- **D-19:** Phase verification adds a read-only `gh api` status check on the advisory recorded in local-only `.private/upstream-disclosure-fragment/`, records its state, restates the push hold. The phase never pushes. `.private/` paths are not copied into public artifacts beyond this pointer.

### Claude's Discretion
- Exact corpus row format and helper names.
- Mechanism behind D-12's accept counting.
- Whether D-01(a)/(b)/(c) and D-02 land as one plan or split by hole.
- Plan count, wave layout and order (6542 work and proxy suite touch disjoint crates and can run in parallel; perturbation stays sequential w.r.t. `crates/`).

### Deferred Ideas (OUT OF SCOPE)
- Scrubbing existing push-hold lines (D-18).
- A proptest or `url`-crate differential layer on top of the corpus.
- Todos `20260816-ci-gates-outlived-their-scope`, `20260611-msi-vcredist-prereq`, `20260611-poc-cert-broker-clean-host`.
</user_constraints>

<phase_requirements>
## Phase Requirements

| ID | Description | Research Support |
|----|-------------|------------------|
| UPSEC-01 | Bundle entry with unresolvable `installed_path` fails `verify_stored_bundles`; pinned by a test that fails pre-change | Sections "Pack trust: what the runtime loads", "Recommended verify_stored_bundles shape", "Red-on-pre-change test recipe" |
| UPSEC-02 | 261014 endpoint-policy fixes locked by one regression suite across both evaluators; mrh WR-03/04/05, ovs WR-C/WR-D, s2p I-3/I-4 closed | Sections on evaluators, corpus design, per-follow-up seams, perturbation table |
| UPSEC-03 | 12-commit Uncovered-Window table with a disposition per commit | Section "UPSEC-03 symbol-level verification" |
</phase_requirements>

## Project Constraints (from CLAUDE.md)

- No `.unwrap()` / `.expect()` in non-test code (`-D clippy::unwrap_used`); test modules use `#[allow(clippy::unwrap_used)]` (the pattern already used by `reverse.rs` test modules; `profile_runtime.rs` tests use `.expect(..)` inside `mod tests`).
- Errors via `NonoError`; fail secure; path comparison by components, never string `starts_with`.
- Tests that touch `HOME`/`XDG_CONFIG_HOME`/`APPDATA` must save/restore (use the existing `with_config_env` + `crate::test_env`).
- Any commit touching a file containing `#[cfg(target_os = ...)]` blocks needs cross-target clippy (linux-gnu via `cross`, apple-darwin via `cargo-zigbuild`). **`crates/nono-cli/src/profile_runtime.rs` contains such blocks (lines 10, 12, 504, 585, 597, 660, 737, 742, 820, 832, 902-947, 1052), so every plan touching it triggers the cross-target gate.** `nono-proxy` `config.rs`, `reverse.rs`, `credential.rs`, `oauth2.rs`, `route.rs` have no `cfg(target_os)` / `cfg(unix)` (grep of `crates/nono-proxy/src` found one hit, `server.rs:3001`, a test). Runbook: `.planning/templates/cross-target-verify-checklist.md`.
- DCO sign-off on commits. `make` is not installed on this host; run direct cargo commands.
- Project skill `.claude/skills/spike-findings-nono` is Windows confinement material; not relevant to this phase (confirmed by name and scope).

## Summary

UPSEC-01 is a small, well-bounded change in one function plus its single caller, but the fix needs more than the one-line upstream port. Read of the install and load code shows the **runtime loads `install_dir/<bundle installed_path>`** (the layout computed by `installed_artifact_relative_path`), while the existing SHA256 loop checks `install_dir/<lockfile key>`, where the key is the registry artifact filename (= manifest `artifact.path`). The two coincide for conventionally laid-out packs and can differ otherwise. Binding both checks to one file is achieved most simply by requiring the bundle `installed_path` to equal the artifact key (component-equal) and hashing the very bytes handed to Sigstore.

UPSEC-02 is mostly test engineering. Both evaluators take `(method: &str, raw_target: &str)`, so a single corpus row format works. Two non-obvious facts shape the plan: (1) forward-gate sites 2 and 3 (`handle_spiffe_route`, `handle_spiffe_assertion_credential`) cannot be driven end to end (they need a live SPIRE source, and `handle_spiffe_route` fails closed on `managed_auth: None` BEFORE reaching the gate), so D-09 for those two sites can only turn red in the structural test or in a new seam; (2) for a perturbation to turn a row red, ambiguity-deny rows must be constructed so the allow rule WOULD match if the ambiguity check were absent, and the evaluate side must assert the `endpoint_policy.ambiguous_path` label.

UPSEC-03 verification changed three rows relative to the review's Section 2.B: #1127 and #1210 are fully PRESENT at symbol level (not PARTIAL), and #983 is PARTIAL-confirmed (pool infrastructure present, forwarding wiring and `tls_intercept` absent).

**Primary recommendation:** Land UPSEC-01 as TDD in `profile_runtime.rs` (tests red first through `verify_profile_packs`, whose signature does not change), keep the order "name-set checks, then per-entry path check, then exists, then binding, then hash, then crypto", and build the proxy suite as `crates/nono-proxy/src/config/endpoint_regression.rs` with rows that carry a literal verdict AND, for denials, the control that must fire.

## Architectural Responsibility Map

| Capability | Primary Tier | Secondary Tier | Rationale |
|------------|-------------|----------------|-----------|
| Pack trust verification (hash, bundle coverage, signer pin) | CLI (`nono-sandbox-cli`, `profile_runtime.rs`) | Core `nono::trust` (Sigstore verify primitives) | CLI owns policy; library only provides `verify_bundle`, `extract_all_subjects`, `load_bundle_from_str` |
| Endpoint path matching and ambiguity denial | Proxy crate (`config.rs`) | — | Shared by Windows, Linux, macOS; no cfg gating |
| Forward-path equality gate | Proxy crate (`reverse.rs::resolve_upstream_target` + `config.rs::forward_path_matches_policy`) | — | Runs before host check and any credential mint |
| url_path credential/replacement validation (WR-03) | Proxy crate (`RouteConfig::validate`, `CredentialStore::load`) | CLI profile layer converts to `RouteConfig` (`network_policy.rs:240`) | Proxy `RouteStore::load` is the single choke point for CLI and embedders |
| Disposition table | Planning docs | — | Audit artifact, no code |

## Standard Stack

No new external packages. Everything below is already a dependency.

### Core (existing)
| Library | Purpose | Notes |
|---------|---------|-------|
| `globset` | Endpoint glob matching with `literal_separator(true)` | `config.rs:1216,1379,1434` |
| `urlencoding` | Percent decode in `normalize_path` / `path_is_ambiguous` | `decode_binary` + lossy UTF-8 |
| `url` | Forwarder wire path (`parse_upstream_url`) and `forward_path_matches_policy` | The corpus gate dimension should use the real crate, not a re-implementation |
| `sha2` | SHA-256 of artifact bytes in `profile_runtime.rs` | Already imported there |
| `serde_json`, `tempfile`, `tokio` | Test fixtures / harness | Existing |

**Installation:** none.

## Package Legitimacy Audit

No external packages are added or changed in this phase. slopcheck not run (nothing to check). Packages removed: none. Packages flagged: none.

## Architecture Patterns

### Data flow: pack verification (target shape)

```
nono run --profile <ref>
  -> profile::load_registry_profile_with_context   (profile/mod.rs:3050)
       reads install_dir/package.json, then install_dir/profiles/<install_as>.json   <-- files the runtime LOADS
  -> prepare_profile_with_context -> verify_profile_packs(packs, profile)   (profile_runtime.rs:97)
       lockfile entry required                     (PackageVerification)
       for each (artifact_name, locked) in locked_pkg.artifacts:  SHA256 of install_dir/artifact_name
       session hook scripts must be lockfile keys
       .nono-trust.bundle required; provenance.signer_identity required
       -> verify_stored_bundles(install_dir, bundle_path, pack_ref, Some(pinned), &locked_pkg.artifacts)   [new param]
            1. parse entries; reject duplicate names, names not in (lock keys + "package.json"),
               lock keys with no entry, (recommended) missing "package.json" entry
            2. per entry: validate_bundle_relative_path -> exists? (error text "points at a missing path")
               -> installed_path component-equals artifact_name -> read once -> sha256 == locked.sha256 (and == entry digest)
            3. load_bundle_from_str -> subject name+digest -> verify_bundle(bytes) -> signer pin
```

### Shapes (exact)

- `locked_pkg.artifacts: BTreeMap<String, LockedArtifact>` (`package.rs:148`). `LockedArtifact { sha256: String (lowercase hex), artifact_type: ArtifactType, installed_path: Option<String> }` (`package.rs:163-171`).
- **Naming collision:** `LockedArtifact.installed_path` is the EXTERNAL path (outside the store, `install_dir` feature, used by `nono remove`). The bundle entry's `installed_path` is the store-relative path. Do not confuse them.
- Key = `artifact.filename` from the registry download = manifest `artifact.path` (validated by `validate_relative_path`); `update_lockfile` (`package_cmd.rs:1309-1343`) inserts `artifact.filename.clone()` and **filters out `package.json`**.
- Bundle file: JSON array of objects `{ "artifact": <filename>, "installed_path": <store-relative>, "digest": <sha256 hex>, "bundle": <sigstore bundle JSON> }` written by `write_supporting_artifacts` (`package_cmd.rs:953-1017`). One `package.json` entry (`installed_path: "package.json"`) plus one per manifest artifact, where `installed_path = installed_artifact_relative_path(artifact)` (`package_cmd.rs:1030`): `profiles/{install_as}.json`, `instructions/<file>`, `trust-policy.json`, `groups.json`, `hooks/<file>`, `scripts/<file>`, `plugins/<file>`.
- Therefore the exact invariant sets are: **required bundle names = lock keys**; **allowed bundle names = lock keys + `package.json`**; duplicates rejected. (Older test helpers once wrote a `package.json` lock key; the invariant handles it because `package.json` is in both sets.)

### Pack trust: what the runtime actually loads (Q1)

- The profile file loaded is `install_dir/profiles/<install_as or artifact.path>.json` (`profile/mod.rs:3109-3114`), preceded by reading `install_dir/package.json` (`:3081-3096`). Session-hook scripts are `$PACK_DIR/<rest>` joined onto `install_dir` (`resolve_store_pack_session_hooks`, `:3024-3043`), and `verify_profile_packs` requires their install-relative path to be a lockfile key (`profile_runtime.rs:189-217`).
- That is the bundle's `installed_path` layout, not `artifact_name` (the source name). The signer check already reads `install_dir.join(installed_path)` (`:318-320`); the hash loop reads `install_dir.join(artifact_name)` (`:155-156`).
- A pack whose key differs from its installed layout already fails the hash loop ("missing artifact"), because installation writes only the installed layout (`install_manifest_artifact`, `package_cmd.rs:1094+`). So requiring `installed_path == artifact_name` introduces no new breakage for packs that work today [reasoned from code; no registry sample pack inspected; confidence MEDIUM].
- **Recommendation (binding rule):** in `verify_stored_bundles`, after the exists check, require `Path::new(installed_path)` component-equal to `Path::new(artifact_name)` (legacy bundles without `installed_path` already fall back to `artifact_name`); then read the file ONCE and (i) compare its SHA-256 to `locked.sha256` and to the entry `digest`, (ii) pass the same bytes to `verify_bundle`. `verify_bundle` binds bytes to the bundle's signed digest (`crates/nono/src/trust/bundle.rs:379-392`, `sigstore_verify::verify(artifact_bytes, ..)`). This ties SHA256, Sigstore and the runtime-loaded file to one path and one read (also removes the hash-loop-then-reread window).
- Pre-existing hole of the same class that D-01 does not list: `policy.rs:1466 load_package_groups` reads `groups.json` of EVERY lockfile package at policy load with no hash or signer check (`validate_groups` runs only at install). See Open Question 1.
- `crates/nono-cli/tests/offline_verify_extended_trust_bundle.rs` contains a standalone COPY of `validate_bundle_relative_path` (lines 46-70); it cannot catch production drift. Do not use it as evidence for any hole.

### Ordering to preserve (D-04 message parity)

Upstream's test has `installed_path` ("hooks/does-not-exist.sh") differing from the artifact name AND missing, and expects "points at a missing path". So the missing-path check must run BEFORE the binding check. Recommended order: name-set checks, `validate_bundle_relative_path` (keep first, per CONTEXT), exists -> `PackageVerification` with the upstream text, binding, read+hash, then Sigstore.

### Red-on-pre-change test recipe (Q2)

Existing coverage in `profile_runtime.rs` `mod tests`: only `verify_profile_packs_requires_lockfile_entry_for_installed_pack` and `verify_profile_packs_requires_trust_bundle_for_locked_pack` (lines ~1164, ~1180), with helpers `with_config_env` (1029), `create_pack_dir` (1099), `write_lockfile_with_artifact` (1113, single artifact only). There are NO existing `verify_stored_bundles` tests, and upstream's helper `build_pack_with_scripts` does not exist in the fork. Wave 0 must add: a multi-artifact lockfile writer, a bundle writer (`serde_json::json!([...])` with `"bundle": {}`), and a hash helper.

A forged Sigstore bundle cannot be made, so every negative test must hit a NEW check that runs before `load_bundle_from_str` / `verify_bundle`. Red-on-pre-change then comes from the pre-change code either returning `Ok(())` or failing later with a different message; assert the NEW message text.

| Hole | Test route (signature-stable) | Fixture | Pre-change result | Post-change assert |
|------|------------------------------|---------|-------------------|--------------------|
| (a) | `verify_profile_packs` (or `verify_stored_bundles` 4-arg in a first commit) | lock key `hooks/before.sh`, file + correct hash on disk, bundle entry `installed_path: "hooks/does-not-exist.sh"`, `bundle: {}` | `continue` -> `Ok(())` | `Err`, text contains "points at a missing path" and `--force` |
| (b1) empty bundle | `verify_profile_packs` | one locked artifact, file+hash ok, `.nono-trust.bundle` = `[]` | `Ok(())` | `Err` PackageVerification naming the uncovered artifact |
| (b2) missing entry | `verify_profile_packs` | lock has A and B, bundle only A (`bundle: {}`) | `Err` from bundle parse of A, different text | `Err` containing "no trust bundle entry for 'B'" (name-set checks run before any crypto) |
| (b3) duplicate | same | two entries for A | different/none | `Err` "duplicate" |
| (c) binding | same | lock key `profiles/a.json` (content X, correct hash), entry artifact `profiles/a.json`, `installed_path: "profiles/b.json"` where b exists with content Y | fails at bundle parse (different text) | `Err` containing the binding text; add a second case where `installed_path` equals the name but file bytes hash differently from the lock |
| D-02 | same | bundle has extra entry `hooks/extra.sh` not in lock | different text | `Err` containing "not in the lockfile" and `nono pull <ref> --force` |

Commit discipline: commit 1 = tests only, run them against the unchanged code and capture the red output (VERIFICATION evidence); commit 2 = fix. If `verify_stored_bundles` gains a parameter, tests that call it directly must change in commit 2; routing through `verify_profile_packs` avoids that. Positive-path test (a genuinely signed pack still verifies) has no fixture in the repo (only a real Fulcio cert test at `bundle.rs:1479`); see Open Question 2.

### Upstream fix fb450213 (Q3)

Present locally (`git cat-file -t fb450213` = commit; remotes `upstream` = nolabs-ai/nono). It touches only `profile_runtime.rs`: replaces the `continue` with `return Err(PackageInstall("trust bundle entry for '{}' in pack '{}' points at a missing path ('{}') - reinstall with: nono pull {} --force"))` and adds the test named in D-04 using `build_pack_with_scripts` (absent here) and a bundle with `digest` = 64 zeros and `bundle: {}`. Fork delta: use `PackageVerification` (D-03) and write the fixture with the fork's helpers. The upstream fix is one line; D-01(b)/(c)/D-02 are fork-added scope.

## Proxy: evaluators and corpus (Q4, Q5)

### Evaluator signatures (config.rs, located by symbol)
- `CompiledEndpointRules::compile(&[EndpointRule]) -> Result<Self,String>`; `pub fn is_allowed(&self, method: &str, path: &str) -> bool` (`:1232`). Empty rule set -> `true`; `path_is_ambiguous(path)` -> `false`; else `normalize_path` then any rule with method `*` or ascii-case-insensitive equal and glob match.
- `CompiledEndpointPolicy::compile(Option<&EndpointPolicyConfig>, &[EndpointRule]) -> Result<Self,String>`; `pub fn evaluate<'a>(&'a self, method: &str, path: &str) -> EndpointPolicyOutcome<'a>` (`:1327`). Ambiguity check runs only `if !self.allows_all_without_l7()`; denial uses `rule_label == "endpoint_policy.ambiguous_path"`. Order deny, approve, allow, default.
- Both take `(method, raw request target incl. query/fragment)`. They differ in what matters: (1) `evaluate` supports deny/approve/default so a row needs a policy shape; (2) the allow-all bypass: with no rules and default Allow, `evaluate` skips the ambiguity check, and `is_allowed` returns `true` before it; both agree there, and that is a documented behavior to pin; (3) `evaluate` returns a label, which lets a row assert WHICH control fired.
- Mapping for the agreement assert: build rules as legacy `EndpointRule`s; `is_allowed` == `matches!(CompiledEndpointPolicy::compile(None,&rules).evaluate(..), Allow{..})`. Explicit-policy rows (deny list, default Allow) are asserted on `evaluate` only.
- Helpers: `normalize_path` (`:1478`), `path_is_ambiguous` (`:1515`), `resolve_dot_segments` (`:1449`), `forward_path_matches_policy(route_upstream, request_path, wire_path)` (`:1572`) all `pub(crate)`/private within `config`. A child module `config::endpoint_regression` (file `crates/nono-proxy/src/config/endpoint_regression.rs`, declared `#[cfg(test)] mod endpoint_regression;` in `config.rs`) sees them via `use super::*;`.
- Existing `mod tests` at `config.rs:1776`; relevant seeds: `ghsa_8r33_*` (2744-2939), `wr01_*` (2945-3052). A third, test-only evaluator exists: `endpoint_allowed` (`config.rs:1424`, `#[cfg(test)]`); and a CLI diagnostic mirror `path_matches_endpoint_rules` + its own `normalize_path` in `crates/nono-cli/src/query_ext.rs:~380-427` (display approximation, not access control; shares the #1828 fix, commit f38bbb81 touched it). Decide whether to cover it in the nono-sandbox-cli crate; it is outside D-05's two evaluators.

### Suggested row format
```rust
struct Row {
    name: &'static str,
    rules: &'static [(&'static str /*method*/, &'static str /*glob*/)],
    method: &'static str,
    target: &'static str,         // raw request target
    allow: bool,                  // literal, hand-derived
    deny_by: Option<DenyBy>,      // Ambiguous | NoMatch ; checked against evaluate()'s label
}
```
Run every row through `is_allowed`, `evaluate` (legacy shape), and assert agreement; add a second table for explicit-policy shapes (deny list, default Allow/Deny/Approve).

### Hand-derived atom verdicts (rule `GET /v1/**`; target `/v1/<atom>/x` unless noted)
Derived by reading `path_is_ambiguous` / `normalize_path`; the executor must still reason each row independently (D-07) and confirm by running.
- `%2e`, `%2E`, `.%2e`, `%2f`, `%2F` -> Deny, Ambiguous (raw encoded dot/slash substring).
- `\`, `%5c`, `;`, `%3b`, `%00`, `%23`, `%25`, `%252e` -> Deny, Ambiguous (decoded `\`, `;`, control, `#`, residual `%`).
- raw `#` anywhere (`/v1/secrets#/../public/x`) -> Deny, Ambiguous (checked before the query split).
- `%FF` -> Allow (lossy decode to U+FFFD; not control, no residual `%`); `...` -> Allow (ordinary segment).
- `/v1/a/../b` -> Allow (normalizes to `/v1/b`); `/v1/../v2/x` -> Deny, NoMatch (normalizes to `/v2/x`); `/x/../../v1/y` and `/../v1/y` -> Deny, Ambiguous (above-root, even though `/v1/y` would match).
- `/v1//x` -> Allow; `/v1//../x` -> Deny, Ambiguous (interior empty + `..`).
- Rule `GET /v1/*`: `/v1/a` Allow, `/v1/a/b` Deny NoMatch (#1828); method `get` Allow, `POST` Deny NoMatch; `/v1/x?k=%2e%2e;a#` : the `#` makes it Ambiguous; `/v1/x?k=%2e` Allow (query exempt).
- Empty rule set with `/a/..;x/%2e%2e/b` -> Allow on both (documented allow-all bypass).

### Teeth rule for the corpus (feeds D-09)
A Deny row proves a control only if, with that control removed, the path would be ALLOWED. Build Ambiguous rows so the allow rule matches the normalized form, and assert `deny_by` via the `evaluate` label. A NoMatch row proves nothing about the ambiguity check (the default deny would still fire).

### Forward-path gate (3 sites)
- Single gate function: `resolve_upstream_target` (`reverse.rs:1651`) calls `forward_path_matches_policy` (`:1657`). Call sites, by symbol: `handle_reverse_proxy` (`reverse.rs:372-377`), `handle_spiffe_route` (`:665-670`), `handle_spiffe_assertion_credential` (`:1026-1031`). Each denies via `deny_forward_path_mismatch` (403, audit category EndpointPolicy) before `check_host` and before any mint.
- Only site 1 is reachable in an end-to-end test (`ghsa_8r33_drive`, `reverse.rs:4713`, route `http://127.0.0.1:<port>` + `RouteStore::load`). Site 2: `handle_spiffe_route` returns 503 on `managed_auth: None` at `:630-651` BEFORE the gate, and `SpiffeJwtSource` has only a live `connect` (`spiffe.rs:29`; documented in the reverse.rs test comments at ~4562 and ~3280). Site 3: `SpiffeAssertionRoute` needs a live `SpiffeAssertionTokenCache` (`credential.rs:94`).
- Consequence: for sites 2 and 3, D-09 can turn red only in the structural test `wr01_structural_all_upstream_parses_are_gated` (`reverse.rs:5119`: exactly one `parse_upstream_url(` caller, one `Url::parse`, >= 3 `resolve_upstream_target(` sites each followed by `check_host`) or via a new seam. Options: (A, default) keep the structural test, add a behavioral test of `resolve_upstream_target` itself (all three sites call it) and perturb sites 2/3 by replacing the call with a direct `parse_upstream_url`, recording that the structural test goes red; (B, optional, scope increase) add a `#[cfg(test)]` constructor for a SPIFFE-less managed route. The structural test has a known blind spot (mrh WR-01: production text cut at the first `#[cfg(test)]`; the three sites are before `reverse.rs:2628`, so they are scanned).
- Wire path for a corpus gate dimension: compute with the real `url` crate the way `parse_upstream_url` does (`reverse.rs:1702-1739`: `Url::path()` plus `?query`); `parse_upstream_url` is private to `reverse`, so either replicate those ~6 lines with `url::Url` in the corpus module or make a tiny `pub(crate)` helper; the first keeps the API untouched (D-06).

### WR-04 oracle (reverse.rs, `mod tests`)
Delete `wr01_segments` (`:4982`), `wr01_wire_segments` (`:5001`), `wr01_corpus` (`:5011`) and `wr01_differential_gate_vs_matcher_and_url_crate` (`:5037-5075`) (the oracle at `:5055-5071`). Keep `wr01_differential_hard_coded_exploits_rejected` (`:5078`, literal rows) and the structural tests. Move the gate dimension to literal rows in the corpus.

### WR-05 / I-4 (timing -> direct evidence)
- 500 ms window: `ghsa_8r33_drive` (`reverse.rs:4713-4862`), `window = 500ms` at `:4853-4858`, `accept_rx.recv_timeout(window)`, plus a 10 s acceptor thread. Also `wr02_tests::drive` uses `timeout(500ms, origin_handle)` at `:5456` (positive path, not a negative assertion).
- Deterministic replacement [reasoned, MEDIUM]: keep the std `TcpListener` (nonblocking) in the test; after `handle_reverse_proxy` has returned and the client response is read, call `origin.accept()` once. A loopback `connect()` completes in-kernel into the backlog before the proxy proceeds, so any dial made before the handler returned is already acceptable; `Err(WouldBlock)` means zero accepts. No sleep, no window. Keep the 5 s signal wait only for the positive (forwarded) case, where it is a success-path wait, not a negative inference.
- `elapsed < 2s` sites, all in `mod s2p_tests`: `s2p_connect_http_refuses_non_loopback_resolved_set` (`:5830`), `s2p_connect_http_refuses_hostname_without_resolution` (`:5840`), `s2p_e2e_http_non_loopback_literal_refused_before_connect` (`:6038`). Replace with: error-text assertions (already present) plus a mixed-resolution unit using a live loopback listener, e.g. `connect_upstream(Http, host, port, &[listener_addr, 192.0.2.1:80], ..)` and assert the listener accept count is zero (a gate moved after the dial would go red). For the pure non-loopback literal (no observable listener), the evidence is the 502, the `UpstreamConnectFailed` audit reason "refusing insecure http upstream", and no credential in the dump.
- I-3: `s2p_e2e_http_ipv6_loopback_route` (`:6020-6026`): change the `else { eprintln; return }` to `panic!` unless `NONO_TEST_SKIP_IPV6` is set, in which case print a loud `SKIPPED` line. Reading an env var in a test is fine; do not mutate it. (Baseline: this test passes on the Windows host today.)

### WR-03 (url_path credential / replacement)
- Config strings: `RouteConfig::validate` (`config.rs:1056`) is the existing fail-closed hook (called by `RouteStore::load`); today it validates header name/format, spiffe, capture, but NOT `path_pattern` / `path_replacement`. The "exactly one `{}`" check currently happens per request in `transform_url_path` (`reverse.rs:3983`) and `validate_phantom_token_in_path` (`:3872`); moving it to load is a fail-closed bonus.
- Credential value: loaded in `CredentialStore::load` (`credential.rs:259`, `load_secret_by_ref`), then stored in `LoadedCredential.raw_credential` (`:301-311`); splice happens in `transform_url_path` (`:4034-4041`), and the forward gate's expected side is the POST-transform path, so the gate does not cover the splice.
- Recommended rule, reusing one atom source of truth: for `InjectMode::UrlPath`, form `probe = replacement.replace("{}", credential)` and reject (return `ProxyError::Config`/`Credential`, whole proxy start) if `path_is_ambiguous(probe)` OR the credential contains `/` OR the credential is exactly `.` or `..`. Error text names the route and the atom CLASS only, never the value (redaction rules from ovs/q93). Replacement defaults to the pattern when absent (`reverse.rs:3968`). `...` and `%FF` in a credential are not path-shaping and stay allowed.
- Caveat (Open Question 3): rejecting a bare `/` rejects base64 credentials that contain `/`; D-11's atom list does not name bare `/`.

### WR-C / WR-D seams (ovs)
- `assert_run_clean` (`reverse.rs:5468`) and `pct_all` (`:5267`) live in private `mod wr02_tests` (`:5259`) in `reverse.rs`, unit tests, not under `tests/`. Existing call sites pass `&[REAL, PHANTOM]`; `cap::assert_clean` lowercases both sides (`wr02_capture`, `:5185`). WR-C: have `assert_run_clean` always append `pct_all(PHANTOM,true)` and `pct_all(PHANTOM,false)` when PHANTOM is among the needles, and add one successful `url_path` request whose path carries `pct_all(PHANTOM, ..)` (note `validate_phantom_token_in_path` compares the RAW path slice to the session token, so an encoded phantom is rejected with 401 at `:275-300`; the test asserts that rejection path leaks nothing, matching `wr02_audit_reason_lacks_phantom` at `:5562`, which already sends an encoded phantom to a denied route).
- `exchange_jwt_assertion` (`oauth2.rs:611`) fetches the SVID first (`jwt_source.fetch_token`, needs live SPIRE), so it cannot be unit-driven (its own test comment at ~860 says so). Seam: split the post-fetch half into a function taking `(assertion: Zeroizing<String>, spiffe_id, token_url, extra_params, tls_connector)`; test against a loopback `http://127.0.0.1:<port>/token` listener (`validate_token_url_scheme` allows loopback http) returning 401 with a body that echoes the assertion, and 200 with malformed JSON; assert the `ProxyError` text and captured tracing events (`wr02_capture::install`, current-thread `#[tokio::test]`) contain no assertion/token. Error sites in play: `oauth2.rs:638-710` (`invalid token_url`, status-only message, `parse_token_response` at `:439` formats a `serde_json` error).
- SPIFFE `RedactedTarget` audit paths: `reverse.rs:935` (`handle_spiffe_route`) and `:1297` (`handle_spiffe_assertion_credential`), both after a successful live forward; unreachable in unit tests. Seam: extract one helper (e.g. `audit_path(upstream_path, session_token) -> String`) used by both sites and unit-test it, or use the SPIRE-gated `tests/spiffe_integration.rs` lane (not runnable here).
- Header / basic_auth / require_auth failure paths: `handle_reverse_proxy` auth block (`reverse.rs:271-327`), `validate_phantom_token` (`:1344`, logs header NAME only), and the spiffe auth gates. Test via `wr02_tests::drive` but note it hardcodes `remaining_header = b"Host: localhost\r\n\r\n"`; add a header parameter so wrong/missing token cases can be sent, then `assert_run_clean(&run,&events,&[REAL,PHANTOM, <wrong token>])` (audit dump, response, error text, tracing events).

## Don't Hand-Roll

| Problem | Don't Build | Use Instead | Why |
|---------|-------------|-------------|-----|
| Path atom classification for WR-03 | A second atom list | `path_is_ambiguous` plus the two extra rules above | One source of truth keeps D-11 "same atom list as D-07" true by construction |
| Wire path in the corpus | A re-implemented URL canonicalizer | `url::Url` exactly as `parse_upstream_url` | WR-04's complaint was an oracle that mirrors the code under test |
| Zero-accept evidence | Sleep-based windows | Nonblocking `accept()` on the test-owned listener after the handler returns | Deterministic |
| Sigstore verification | Any custom digest check as a substitute | `nono::trust::verify_bundle` | Library primitive; only ADD the lockfile digest binding |

## Common Pitfalls

1. **Allow-path coverage illusion (P117 lesson).** Ambiguity-deny rows that would also be denied by default-deny prove nothing. Use the teeth rule and the label assertion.
2. **Guard predicate width.** The hole-(b) check must run over the lockfile key set, not over bundle entries; assert the classification rule on both mirrors (empty bundle, missing entry, extra entry, duplicate).
3. **Wrong selector passes with 0 tests.** `-p nono`/`-p nono-cli` do not resolve; `nono-sandbox-cli` has no lib target. Require "exits 0 AND >= 1 test ran".
4. **Env isolation.** Pack tests must go through `with_config_env` (sets `XDG_CONFIG_HOME` and `APPDATA`). The real `%APPDATA%\nono\packages\lockfile.json` on this host holds a stale `acme/widget` fixture dated 2026-06-12 (an old leak); do not read it as evidence and do not run pack tests outside `with_config_env`.
5. **Perturbation hazard.** `git checkout -- crates/` restores wipe uncommitted edits; commit all planned work first, run perturbations sequentially, nothing else editing `crates/` (D-10, memory 261014-q93).
6. **Disclosure hygiene.** Existing test names contain `ghsa_8r33`; new names/comments/commit messages must describe fork behavior only ("rejects a fragment in the request target"). Do not cite the unpublished advisory id; do not copy `.private/` contents.
7. **Pre-change red for compile-breaking signature changes.** A test that stops compiling is not behavioral red; route negative tests through the unchanged `verify_profile_packs`.
8. **Hole (c) cannot be positively proven with a fake bundle.** The tests prove the new checks fire before crypto; they do not prove a real signed pack still verifies (Open Question 2).
9. **Ordering comment drift (observation, outside scope):** `proxy_runtime.rs:428-446` says `--allow-endpoint` restrictions run "before domain-endpoint routes are merged", but `resolved.routes.extend(endpoint_routes)` happens at `:398` before `build_proxy_config`; a prefix equal to an `_ep_*` route would match. Record for Phase 122 if relevant.

## Perturbation table (D-09, Q10)

Fix commits (git log, by subject): `e62eaecd` (normalize + `path_is_ambiguous`), `f38bbb81` (`literal_separator`), `75f64beb` (fragment), `2b6e2049` (gate + interior-empty rule), `6119ca29` + `64a468d9` (loopback-only http).

| Fix | Scratch revert (by symbol) | Rows expected red |
|-----|---------------------------|-------------------|
| Dot-segment normalization (lgu) | `resolve_dot_segments`: make the `".."` arm push instead of pop (or `normalize_path` rejoin without resolving) | `/v1/a/../b` Allow; `/v1/../v2/x` NoMatch; gate rows relying on `/a/./b` |
| Encoded/ambiguous stage (lgu) | `path_is_ambiguous`: drop the `lower.contains("%2e")\|\|"%2f"` early return (`:1525`); separately drop the decoded `;`/`\`/`%`/control arm (`:1530-1535`) | `%2e`/`%2E`/`.%2e`/`%2f` rows (first revert); `;`, `\`, `%5c`, `%00`, `%25` rows (second) |
| #1828 star segment | `.literal_separator(true)` removed at `CompiledEndpointRules::compile` (`:1216-1218`) and `compile_policy_rules` (`:1379-1381`), done separately per evaluator; also `query_ext.rs:418` and `endpoint_allowed` (`:1434`) mirrors | `/v1/*` vs `/v1/a/b` on `is_allowed` (first), on `evaluate` (second) |
| Above-root deny | `path_is_ambiguous` last line `resolve_dot_segments(&decoded).1` -> `false` (`:1554`) | `/x/../../v1/y`, `/../v1/y`, `/..` (allow rule matches the clamped form) |
| Fragment | remove `if path.contains('#')` (`:1520-1522`); separately remove `c == '#'` from the decoded arm | raw `#` rows (first), `%23` rows (second) |
| Empty segment + `..` | remove the `has_dotdot && has_interior_empty` return (`:1551-1553`) | `/v1//../x` on the policy evaluators; on the forward gate the url crate then diverges, so the gate rows (`/v1/secrets//../public/x`) catch it independently |
| Forward gate (site 1) | in `resolve_upstream_target` make the `forward_path_matches_policy` check pass (`:1657`) | gate rows and e2e `wr01_e2e_gate_alone_blocks_on_unconstrained_route` |
| Forward gate (sites 2, 3) | replace the `resolve_upstream_target(..)?` call with a direct ungated `parse_upstream_url` at `:665` / `:1026` one at a time | only the structural test goes red unless Option B is built; record this honestly |
| Loopback-only http | `is_local_only_target` -> `true` (`:1481`); separately remove the `validate_http_upstream_target` call in `connect_upstream` (`:1637`); `reject_non_loopback_http_literal` call in `route.rs:232`; `http_scheme_gate` calls at `reverse.rs:711`, `:1063` | `s2p_http_rejects_*`, `s2p_connect_http_refuses_*`, e2e non-loopback literal, `s2p_scheme_gate_before_mint` + structural D-17 test |

Protocol: commit first; for each row of the table run `cargo test -p nono-sandbox-proxy --lib -- config::endpoint_regression reverse::` capturing failing test names; `git checkout -- crates/nono-proxy/src/<file>`; confirm `git status` clean; next fix.

## UPSEC-03: symbol-level verification of the 12 commits (Q8)

Method: `git show --stat` plus added identifiers per commit, then grep of the fork. Commits all exist locally. Table input is `116-DIVERGENCE-LEDGER.md` "Uncovered-Window Finding" and review Section 2.B.

| sha | PR | Symbols checked (fork) | Result | Proposed disposition |
|-----|----|------------------------|--------|----------------------|
| c5c7f56e | #1538 | `AuditIngestEnvelope`, `AuditIngestReceipt`, `AuditSyncArgs`, `audit_client`, `platform_client`, "enroll", "audit-delivery": 0 hits in `crates/`; `audit_client.rs`, `platform_client.rs` files absent | ABSENT | DEFER (operator, locked D-16) |
| e9c17607 | #1497 | `host_allowlist_active` / `proxy_with_custom_credential` absent. Fork `build_proxy_config_from_flags` (`proxy_runtime.rs:349-461`) has no loop adding credential upstream hosts to `plain_hosts` (only `endpoint_routes` upstreams, `:391-397`) | ABSENT; the over-restriction mechanism looks different in the fork, semantic read needed | NETH-05 (Phase 122), locked |
| ebdbe4c9 | #1428 | `RouteRateLimiter`, `rate_limit.rs`: 0 hits (`rate_limit` matches elsewhere are unrelated diag/exec code) | ABSENT (upstream also edits `tls_intercept/*`, which the fork lacks) | NETH-05, locked |
| b3b048bf | #1392 | `validate_proxy_conflicts`, `has_upstream_proxy`, `block_net_with_upstream_proxy_errors`: 0 hits. Fork currently warns and ignores proxy config under `--block-net` (`proxy_runtime.rs:183-200`) | ABSENT | NETH-05, locked |
| 46bcfbb9 | #1127 | `parse_allow_endpoint_arg` (`proxy_runtime.rs:89`), tests incl. `test_allow_endpoint_applied_to_credential_route` / `_unknown_service_errors` / `_no_credential_errors`, `endpoint_restrictions` field (`launch_runtime.rs:143`), wiring `proxy_runtime.rs:214-237` and `:433-446`, `proxy_command.rs:177`, test comment cites 46bcfbb9 | **PRESENT** (review said PARTIAL). Only delta: restrictions applied after endpoint routes are merged | ALREADY PRESENT, no action |
| cdeeb5b9 | #983 | PRESENT: `pool.rs` (`UpstreamPool`, `PinnedResolver`, `send`, `pin_host`), `enable_h2` config + `args.allow_http2`, `LoadedRoute.tls_client_config`/`tls_config_key`. ABSENT: `pool_forward`, `inject_credential_structured`, `transform_path_for_credential`, `auth_mechanism_for_inject_mode`, all of `tls_intercept/*`, `forward.rs`. `upstream_pool` is only a ctx field in `reverse.rs` (`:65`), not used by production forwarding | PARTIAL confirmed (infrastructure only) | Not in D-16. Proposed: SKIP/fork-preserve (no `tls_intercept` by D-40-B2 lock; h2 server side out of scope) [ASSUMED, operator to confirm] |
| 72bcfd66 | #1225 | `enum NetworkIntent` (`launch_runtime.rs:160`), `is_proxy_active` (`:174`), `proxy_options` (`:179`), `prepare_proxy_launch_options -> NetworkIntent`, many "Upstream 72bcfd66" comments | PRESENT | ALREADY PRESENT |
| 08ca19a8 | #1243 | `host_port_matches` (`route.rs:479`, doc cites 08ca19a8), `extract_host_port` preserves wildcard, host_port_matches tests (`route.rs:1160-1213`) | PRESENT | ALREADY PRESENT |
| 5b8e94da | #1207 | `V9FS_MAGIC` (`linux.rs:423`), `fs_type_unsupported`, 9P warning (`:1067`), tests (`:5423+`) | PRESENT (Linux) | ALREADY PRESENT |
| 9ce74e92 | #1210 | `recv_raw_fd_number` (`supervisor/socket.rs:185`), `pidfd_open`/`pidfd_getfd` handshake (`exec_strategy.rs:1464-1565`, `:1849-1885`, `:4153-4185`), "no check_fd block" filters (`linux.rs:4636,4684`), AfUnixOnly pass-through before rate limiter (`supervisor_linux.rs:1078-1104`) | **PRESENT** (review said PARTIAL / different mechanism; the upstream mechanism is in the fork) | ALREADY PRESENT (Linux). Residual: `crates/nono-cli/tests/socket_access_run.rs` exists; not diffed |
| 062344a9 | #1525 | `load_capability_decisions`, `print_capability_decision`: 0 hits. Fork-native analog: `read_capability_decisions_from_ledger` (`audit_commands.rs:322`) and Windows `AuditEventPayload::CapabilityDecision` | ABSENT by name, fork-native analog exists | SKIP on Windows (locked); Linux-only |
| 46db3ffb | #1254 | `request_approval_with_relay_paused`, `resume_terminal_after_prompt`, `SeccompNotificationState`: 0 hits; fork has `pause_terminal_for_prompt` (`pty_proxy.rs:812`) whose doc comment links to the absent `resume_terminal_after_prompt` (dangling link) | ABSENT (partial pause helper only) | APPR-03 (Phase 125), locked |

Net: 5 PRESENT (#1127, #1225, #1243, #1207, #1210), 1 PARTIAL (#983), 6 ABSENT.

## Validation Architecture

### Test Framework
| Property | Value |
|----------|-------|
| Framework | Rust built-in test runner (cargo 1.98.1, rustc 1.98.1 on host); tokio `#[tokio::test]` for proxy e2e |
| Config file | none (workspace `Cargo.toml`); packages `nono-sandbox-cli`, `nono-sandbox-proxy`, `nono-sandbox` |
| Quick run (pack trust) | `cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_` |
| Quick run (proxy) | `cargo test -p nono-sandbox-proxy --lib -- config::endpoint_regression config::tests:: reverse::` |
| Full suite | `cargo test --workspace` (expect known Windows baseline failures in nono-cli; compare to memory `nono_cli_windows_baseline_test_failures`, figure ~11) |

Verified in this session: `cargo test -p nono-sandbox-proxy --lib -- --list` lists 377 tests; `-- config::tests:: reverse::tests::ghsa reverse::tests::wr01 reverse::wr02_tests reverse::s2p_tests` ran 107 passed in 7.5 s. `cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_` ran 2 tests, 2 passed. Rule: every verification command must also show "running N tests" with N >= 1.

### Phase Requirements -> Test Map
| Req | Behavior | Type | Command | Exists |
|-----|----------|------|---------|--------|
| UPSEC-01 (a) | unresolvable `installed_path` is an error | unit | `cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_stored_bundles_rejects_entry_with_unresolvable_installed_path` | Wave 0 |
| UPSEC-01 (b) | empty bundle / missing / duplicate entry rejected | unit | `... -- profile_runtime::tests::verify_stored_bundles_rejects_` | Wave 0 |
| UPSEC-01 (c) | installed_path != artifact, or bytes != lock sha256, rejected | unit | same prefix | Wave 0 |
| UPSEC-01 D-02 | extra bundle entry rejected, `--force` hint | unit | same prefix | Wave 0 |
| UPSEC-02 corpus | every row on both evaluators + agreement | unit | `cargo test -p nono-sandbox-proxy --lib -- config::endpoint_regression` | Wave 0 |
| UPSEC-02 gate | forward gate literal rows + e2e + structural | unit/e2e | `cargo test -p nono-sandbox-proxy --lib -- reverse::tests::wr01 reverse::tests::ghsa` | partly exists |
| WR-03 | load-time rejection of path-shaping credential/replacement | unit | `cargo test -p nono-sandbox-proxy --lib -- credential::tests:: config::tests::` | Wave 0 |
| WR-05 / I-4 | zero-accept evidence, no timing | unit/e2e | `cargo test -p nono-sandbox-proxy --lib -- reverse::s2p_tests reverse::tests::ghsa` | modify |
| I-3 | IPv6 test fails without opt-out | e2e | `cargo test -p nono-sandbox-proxy --lib -- reverse::s2p_tests::s2p_e2e_http_ipv6_loopback_route` (opt-out: `NONO_TEST_SKIP_IPV6=1`) | modify |
| WR-C / WR-D | encoded phantom; per-site no-secret tests | unit | `cargo test -p nono-sandbox-proxy --lib -- reverse::wr02_tests oauth2::tests::` | Wave 0 |
| UPSEC-03 | table exists, 12 rows, dispositions | doc check | `grep -c "^| \`" <table file>` equals 12 and no row lacks a disposition | Wave 0 |
| Gates | fmt, clippy, tests | gate | `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`; cross-target clippy for the `profile_runtime.rs` plan | n/a |

### Sampling Rate
- Per task commit: the relevant quick-run command above (must report >= 1 test).
- Per wave merge: both quick runs plus `cargo fmt --all -- --check`.
- Phase gate: workspace clippy, full tests vs baseline, cross-target clippy (linux-gnu `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` and `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- ...`, SDKROOT unset) because `profile_runtime.rs` is touched; the D-09 perturbation evidence; D-19 read-only `gh api` status check recorded in VERIFICATION.

### Wave 0 Gaps
- [ ] `profile_runtime.rs` test helpers: multi-artifact lockfile writer, bundle writer, sha256 helper.
- [ ] `crates/nono-proxy/src/config/endpoint_regression.rs` plus `#[cfg(test)] mod endpoint_regression;` in `config.rs`.
- [ ] `wr02_tests::drive` header parameter (auth-failure tests); `oauth2.rs` post-fetch seam; a shared SPIFFE audit-path helper.
- [ ] Positive-path pack fixture (optional, Open Question 2).
- No framework install needed.

## Security Domain

### Applicable ASVS Categories
| Category | Applies | Control |
|----------|---------|---------|
| V5 Input Validation | yes | Reject path-shaping atoms at match time (existing) and at config load (WR-03); component-wise path validation (`validate_bundle_relative_path`) |
| V6 Cryptography | yes | Reuse `nono::trust::verify_bundle`; never hand-roll signature checks |
| V10 Malicious Code / integrity | yes | Lockfile SHA-256 plus Sigstore signer pin must cover the same bytes |
| V7 Error handling / logging | yes | No secrets in errors/audit/tracing (WR-C/WR-D) |
| V2/V3/V4 | no | unchanged |

### Known Threat Patterns
| Pattern | STRIDE | Mitigation |
|---------|--------|------------|
| Verification skipped on a bundle/lock mismatch | Tampering | Fail closed on missing path, uncovered artifact, extra entry, duplicate, binding mismatch |
| Matcher/forwarder path disagreement | Tampering / Elevation | Ambiguity denial plus forward-path equality gate before any credential use |
| Credential splice shapes the request path | Tampering | Load-time rejection (WR-03) |
| Secret leakage via error/audit | Information disclosure | Redacted targets; per-site tests |

## Code Examples

Error shape for the new checks (fork variant, D-03):
```rust
// Source: crates/nono-cli/src/profile_runtime.rs (existing PackageVerification sites at :145, :224, :237)
return Err(nono::NonoError::PackageVerification {
    package: pack_ref.to_string(),
    reason: format!(
        "trust bundle entry for '{}' points at a missing path ('{}') - reinstall with: nono pull {} --force",
        artifact_name, installed_path, pack_ref
    ),
});
```
Name-set check (before any crypto), sketch:
```rust
let mut seen = std::collections::BTreeSet::new();
for e in &entries { /* read "artifact"; if !seen.insert(name) => duplicate error;
   if name != "package.json" && !locked.contains_key(name) => not-in-lockfile error */ }
for key in locked.keys() { if !seen.contains(key.as_str()) { /* no bundle entry for key */ } }
```

## State of the Art

| Old | Current | Impact |
|-----|---------|--------|
| Skip entry whose path is missing | Hard error | Closes the signer-skip hole |
| Differential test with a mirrored oracle | Literal-verdict corpus over both evaluators | Tests no longer share the code's blind spots |
| Timing windows | Deterministic accept evidence | No CI flake |

## Runtime State Inventory

Not a rename/refactor phase; omitted. (One host note: the stale `%APPDATA%\nono\packages\lockfile.json` fixture, pitfall 4.)

## Environment Availability

| Dependency | Required By | Available | Version | Fallback |
|------------|------------|-----------|---------|----------|
| cargo / rustc | all | yes | 1.98.1 | — |
| rustfmt, clippy | gates | yes | 1.9.0 / 0.1.98 | — |
| gh | D-19 status check | yes | 2.91.0 | — |
| cross, docker | linux-gnu clippy | binaries present (`cross`, Docker); daemon state not probed | — | per checklist decision tree |
| cargo-zigbuild | apple-darwin clippy | present | — | zig not probed |
| make | — | no (known) | — | direct cargo |

Note: bash on this host intermittently fails with a cygwin `add_item` error; re-running the same command usually works.

## Assumptions Log

| # | Claim | Section | Risk if Wrong |
|---|-------|---------|---------------|
| A1 | Requiring `installed_path == artifact_name` breaks no installable pack (packs with key != installed layout already fail the hash loop) | Pack trust | A registry pack with a non-conventional manifest path would start failing; fix is reinstall/registry change |
| A2 | Requiring a `package.json` bundle entry will not break legitimately installed packs (new installs always write it; older installs may not) | Recommended shape | Old installs would need `nono pull --force`; may want to gate on user OK |
| A3 | Loopback `connect()` completes into the accept backlog before the proxy proceeds, so one nonblocking `accept()` after the handler returns is conclusive (Windows and Linux) | WR-05 | If wrong, a rare late connect could be missed; verify empirically with a perturbation |
| A4 | `gh api` on the private advisory may 404 for a reporter; the public `/advisories/<GHSA>` endpoint is the fallback | D-19 | Status check records "unreadable" instead of state |
| A5 | #983 proposed disposition SKIP/fork-preserve | UPSEC-03 | Operator may prefer DEFER; label is only a proposal |
| A6 | Hand-derived atom verdicts (e.g. `%FF` Allow) | Corpus | The executor must re-derive each row and run it; a wrong literal is caught only by reasoning |

## Open Questions

1. **`groups.json` loads unverified (`policy.rs:1466 load_package_groups`).** Every lockfile package's `groups.json` is merged into policy with no hash or signer check; D-01's domain sentence ("no artifact can load without its signer having been verified") arguably covers it, but D-01 lists only (a)/(b)/(c). Recommendation: surface to the user; cheapest fix is a lockfile-sha256 check of `groups.json` before parse, fail closed. Not planned unless confirmed.
2. **Positive-path proof.** No fixture of a genuinely signed pack exists; tests prove the new checks fire before crypto only. Recommendation: accept and note in VERIFICATION, or have the operator supply one signed pack for a manual UAT.
3. **Bare `/` in a url_path credential.** Rejecting it is path-shaping-correct but breaks base64 credentials containing `/`. Recommendation: reject (fail closed) and document header mode as the alternative; confirm with the user.
4. **Option A vs B for sites 2/3 of the gate** (structural-only evidence vs a test seam). Recommendation: A, flagged in VERIFICATION.
5. **Cover the `query_ext.rs` diagnostic mirror** in nono-sandbox-cli? Recommendation: one small test of `*` stopping at `/`; outside D-05.

## Sources

### Primary (HIGH, read this session)
- `crates/nono-cli/src/profile_runtime.rs`, `package_cmd.rs`, `package.rs`, `profile/mod.rs`, `policy.rs`, `proxy_runtime.rs`, `launch_runtime.rs`, `exec_strategy*.rs`, `pty_proxy.rs`, `query_ext.rs`
- `crates/nono-proxy/src/config.rs`, `reverse.rs`, `credential.rs`, `oauth2.rs`, `route.rs`, `auth.rs`, `spiffe.rs`, `lib.rs`
- `crates/nono/src/trust/bundle.rs`, `error.rs`
- Local git: `fb450213`, `e62eaecd`, `f38bbb81`, `75f64beb`, `2b6e2049`, `6119ca29`, `64a468d9`, and the 12 Uncovered-Window commits (`git show --stat` and diffs)
- `.planning/quick/261014-{mrh,ovs,s2p}-*/..-REVIEW.md`, `261014-jtz-UPST13-FEATURE-REVIEW.md` Sections 2.A/2.B/7, `116-DIVERGENCE-LEDGER.md` Uncovered-Window Finding
- Executed: `cargo test ... --list` / filtered runs (counts above)

### Secondary / Tertiary
- None; no web sources used.

## Metadata

**Confidence breakdown:**
- Standard stack: HIGH (no new packages)
- Architecture / code locations: HIGH (symbol-level, read)
- Pitfalls and binding rule: MEDIUM (A1-A3)
- UPSEC-03 dispositions beyond D-16: MEDIUM

**Research date:** 2026-10-15
**Valid until:** 2026-11-15 (code moves only with this milestone's own commits)
