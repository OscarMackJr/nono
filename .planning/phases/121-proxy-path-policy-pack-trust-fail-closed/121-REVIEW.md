---
phase: 121-proxy-path-policy-pack-trust-fail-closed
reviewed: 2026-10-15T00:00:00Z
depth: standard
diff_base: 633d0352
files_reviewed: 9
files_reviewed_list:
  - crates/nono-cli/src/policy.rs
  - crates/nono-cli/src/profile_runtime.rs
  - crates/nono-cli/src/query_ext.rs
  - crates/nono-proxy/src/config.rs
  - crates/nono-proxy/src/config/endpoint_regression.rs
  - crates/nono-proxy/src/credential.rs
  - crates/nono-proxy/src/oauth2.rs
  - crates/nono-proxy/src/reverse.rs
  - crates/nono-proxy/src/route.rs
findings:
  critical: 1
  warning: 5
  info: 4
  total: 10
status: issues_found
---

# Phase 121: Code Review Report

**Reviewed:** 2026-10-15
**Depth:** standard (diff `633d0352..HEAD`, plus the code around it)
**Files Reviewed:** 9
**Status:** issues_found

## Summary

I read the changes in the pack-trust path (`verify_pack_trust`, `verify_stored_bundles`, `load_package_groups`) and the proxy path-policy path (the forward gate, `url_path` template and credential checks, the SPIFFE gate helpers, the oauth2 seam). I traced the callers into `package_cmd.rs`, `transform_url_path`, `validate_phantom_token_in_path` and `load_embedded_policy`.

The pack-trust pre-pass is order-independent and fails closed on every malformed shape I tried. Lockfile errors now propagate. `load_package_groups` cannot merge `groups.json` unless the pack passes `verify_pack_trust` and the bytes it parses match the lockfile digest. I found no fail-open in the pack-trust code itself.

The main defect is in the proxy. In `url_path` mode the forward gate does not compare the wire path with the path the matcher evaluated. It compares the wire path with the post-transform path, which is derived from the same string. This phase allows `/` inside a credential, and with that the matched path and the forwarded path can lead to different resources. Neither the gate nor the load-time credential check catches it (CR-01).

Known residuals are not reported again: no SpiffeJwtSource seam, the P11 shadowed re-hash, no signed-pack positive fixture, and the flaky `wr02_audit_reason_lacks_phantom`. WR-02 below is related to the missing positive fixture, but it is a separate, concrete defect, not the residual itself.

## Critical Issues

### CR-01: In `url_path` mode the forward gate compares against a re-derived path, so a `/` in the credential lets the forwarded path differ from the evaluated one

**File:** `crates/nono-proxy/src/reverse.rs:371-377` (gate call). Related: `crates/nono-proxy/src/config.rs:1617-1652` (`forward_path_matches_policy` doc), `crates/nono-proxy/src/credential.rs:558-580` (`validate_substituted_url_path`).

**Issue:**
- The endpoint policy (`is_allowed` / `evaluate`) runs on `upstream_path`, the pre-transform path that contains the phantom token.
- The gate is called with `request_path = transformed_path`, the path after the real credential has been spliced in. `upstream_url` is built from that same string.
- So in `url_path` mode the gate checks that the URL parser kept the transformed path intact. It does not check that the wire path equals what the matcher evaluated. This is the self-canonical comparison the WR-01 invariant forbids.
- The doc comment on `forward_path_matches_policy` says `request_path` is "the exact string the policy evaluated (post-transform in url_path inject mode)". The first half is false: the policy evaluated the pre-transform string.
- The compensating control is the load-time credential probe. It deliberately allows `/` inside a credential (the D-22 interpretation) and only looks at the credential spliced into the template on its own. It never considers how the credential combines with `..` segments the agent supplies.
- In the matched path a `..` pops the whole phantom segment. On the wire it pops only the last segment of the credential.

**Failure scenario** (traced through `validate_phantom_token_in_path`, `path_is_ambiguous`, `transform_url_path`, `forward_path_matches_policy`):
- Setup: route `inject_mode: url_path`, `path_pattern: "/bot{}/"`, an allow rule `GET /bot*/getMe`, and a base64-style credential `abc/def`. That credential loads; the "loads `abc/def+ghi==`" test pins this.
- The agent sends `/svc/bot<phantom>/../botZ/getMe`:
  - The phantom check passes: the first `/bot` occurrence holds the token.
  - `path_is_ambiguous` returns false: there is a `..` but no interior empty segment and no escape above the root.
  - The matcher evaluates `normalize_path` = `/botZ/getMe`, and the rule allows it.
  - The transformed path is `/botabc/def/../botZ/getMe`. The url crate turns it into the wire path `/botabc/botZ/getMe`.
  - Gate: `normalize(wire)` = `/botabc/botZ/getMe` = `normalize(transformed)`, so the request is **forwarded**.
- Result: the origin receives `/botabc/botZ/getMe`, a resource the policy never evaluated, carrying a partial credential. In general the agent can put any allowed absolute path after the leading credential segments.
- How much damage this does depends on the API. The class, though, is exactly the matched-vs-forwarded divergence this phase is meant to close. No row in `endpoint_regression::gate_rows` or `wr01_resolve_upstream_target_behavior_literal_rows` covers `url_path` with a multi-segment credential.

**Fix:** Either of these closes the class. Option (a) is the smallest.
```rust
// (a) credential.rs validate_substituted_url_path: a credential must not add segments
let shaped = secret.contains('?')
    || secret.contains('/')            // a '/' changes how agent `..` resolves around the token
    || path_is_ambiguous(&probe)
    || url_path_has_dot_segment(&probe)
    || url_path_empty_segments(&probe) > url_path_empty_segments(&baseline);
```
```rust
// (b) reverse.rs: anchor the gate to what the matcher evaluated. Substitute the
// credential into the NORMALIZED matched path and require the wire path to equal it.
let evaluated = crate::config::normalize_path(&upstream_path);
let expected = transform_path_for_mode(&cred.inject_mode, &evaluated, /* ... */)?; // a popped token => Err => 403
// then compare normalize(wire remainder) against normalize(expected), not transformed_path
```
If `/` must stay allowed for base64 tokens, also reject any `..` in the request path in `url_path` mode. Add a gate row with a multi-segment credential and a `..` that pops the token segment, expected to deny.

## Warnings

### WR-01: `url_path` template validation does not require a leading `/`, so the credential can be spliced into the URL authority

**File:** `crates/nono-proxy/src/config.rs:1117-1146`

**Issue:**
- `validate_url_path_templates` accepts replacements such as `"{}/"` or `"x{}"`. For example, the probe `x/x` passes every check.
- `handle_reverse_proxy` builds the upstream URL as `route.upstream.trim_end_matches('/') + transformed_path`. A transformed path that does not start with `/` is therefore appended straight onto the host. With a credential like `u@evil.example`, the parsed URL's host becomes attacker- or credential-controlled.
- Today the forward gate denies this, because the normalized remainders differ. One leading-dot form slips through: `./x` normalizes equal and yields a trailing-dot host.
- Even so, the template check is meant to be the load-time control and it does not cover this class. Only the request-time gate stops it.

**Fix:** In `validate_url_path_templates`, reject a pattern or replacement whose probe does not start with `/`:
```rust
if !probe.starts_with('/') {
    return Err(route_config_error(format!(
        "route '{route_label}': {field} must start with '/'; refusing to start")));
}
```
The credential probe should also reject `@` and `:` in the credential, since they are authority delimiters.

### WR-02: The verifier assumes artifact key == install-relative path, but the installer maps them differently; one such pack now breaks every policy load

**File:** `crates/nono-cli/src/profile_runtime.rs:429-441` (new installed_path binding), `profile_runtime.rs:217-247` (`verify_locked_artifact_hashes` joins `install_dir/<lockfile key>`), `crates/nono-cli/src/policy.rs:1484-1495` (requires the literal key `groups.json`).

**Issue:**
- The installer (`package_cmd.rs` `write_supporting_artifacts` / `update_lockfile` / `installed_artifact_relative_path`) records three things:
  - the lockfile key and bundle `artifact` as the download filename, which is the manifest `path`;
  - the on-disk location as the type-derived path: `profiles/<install_as>.json`, `instructions/<file>`, `hooks/<file>`, `groups.json`, and so on;
  - an `installed_path` field, which exists precisely because these two can differ (D-32-15).
- The new checks require `installed_path` to equal `artifact` component-wise, and `load_package_groups` requires a lockfile key spelled exactly `groups.json`.
- Two kinds of pack are rejected:
  - a pack whose manifest path for an Instruction artifact is `CLAUDE.md`, because it is installed at `instructions/CLAUDE.md`;
  - a pack whose Groups artifact is published as anything other than `groups.json`.
- For packs that ship `groups.json`, the failure surfaces from `load_embedded_policy()` (policy.rs:1454). That is on the path of essentially every CLI command, so one such installed pack, even one the active profile never uses, makes every `nono run` fail.
- This fails closed, so it is not a bypass. But there is no positive fixture (accepted residual 4), so nothing would catch it.

**Fix:**
- Bind each entry to the installer's own mapping instead of to the raw key: resolve the expected relative path from the lockfile `artifact_type` plus the manifest, or record the install-relative path in the lockfile at pull time and compare against that.
- In `load_package_groups`, look up the Groups artifact by `artifact_type == ArtifactType::Groups`, not by the literal key.
- Add one positive test that builds a pack with the real `write_supporting_artifacts` + `update_lockfile` output (with `bundle: {}` stubbed) and checks it passes the non-crypto pre-pass.

### WR-03: Pack profile bytes are parsed before verification and never bound to the verified bytes, despite the "one read" claim

**File:** `crates/nono-cli/src/profile_runtime.rs:828-866` (call site), `profile_runtime.rs:97-191`

**Issue:**
- Plan 01's summary says "the hashed file, the signer-checked file and the loaded file are one read of one path."
- That holds within `verify_stored_bundles`, and for `groups.json` it holds through the digest compare. It does not hold for profile packs:
  - `verify_profile_packs(&packs, &profile)` receives a `Profile` that was already parsed from a separate, earlier read of `profiles/<name>.json`, via `load_profile` / `find_pack_store_profile`;
  - pack hooks are read again later by `install_profile_hooks` and at session-hook execution.
- A writer to the pack store can therefore swap the profile file between load and verify (malicious bytes loaded, then the original restored before verify).
- The window predates this phase, but the phase claims to have closed it.

**Fix:**
- At profile load, hash the exact bytes parsed from a pack profile and carry the digest on the `Profile` (or keep the bytes).
- In `verify_profile_packs`, require that digest to equal the lockfile sha256 for that artifact.
- Alternatively, run `verify_pack_trust` before parsing and parse from the verified bytes.
- Correct the SUMMARY claim either way.

### WR-04: The new lockfile/groups tests can make the cached `load_embedded_policy()` fail in concurrent, unlocked tests

**File:** `crates/nono-cli/src/policy.rs:3604-3622` (`with_pack_config_env`) and `policy.rs:1440-1457` (`load_embedded_policy`)

**Issue:**
- `load_package_groups` now returns `Err` for a pack with `groups.json` but no trust bundle. The new tests create exactly that state under a process-wide `XDG_CONFIG_HOME` / `APPDATA` override.
- `load_embedded_policy` is a first-caller-wins `OnceLock` that reads the lockfile through those same env vars. Many tests call it without taking `test_env::lock_env()`: `main.rs` `test_sensitive_paths_defined`, `capability_ext.rs:1447`, `profile/builtin.rs:453`, and others.
- If one of those runs first while a pack test holds the override, it gets `Err` and panics on `.expect(...)`.
- This is the parallel env-var flake class CLAUDE.md warns about. The old code swallowed errors, so it surfaced differently (it silently merged the test group into the cache).

**Fix:** Do either of:
- Make `load_embedded_policy` under `#[cfg(test)]` skip `load_package_groups` (tests that need pack groups call it directly, as these do).
- Have every `load_embedded_policy` test caller take `lock_env()`.

### WR-05: `--dry-run` now fails on any unverifiable pack with `groups.json`, contradicting the documented skip

**File:** `crates/nono-cli/src/profile_runtime.rs:843-858` vs `crates/nono-cli/src/policy.rs:1497`

**Issue:**
- The dry-run branch skips `verify_profile_packs`, and its comment says this keeps `--dry-run` usable "while recovering missing metadata".
- `load_package_groups` now runs full `verify_pack_trust` through `load_embedded_policy()` on every invocation, dry-run included. A pack missing its bundle or lockfile entry therefore aborts dry-run as well.
- This is fail-secure, but the comment and the behavior now disagree, and operators following the documented recovery flow will be stuck.

**Fix:** Update the comment (and any docs) to say that packs shipping `groups.json` are verified even on `--dry-run`, or deliberately thread a "skip pack groups" flag for dry-run. The first option is preferred, since groups are policy.

## Info

### IN-01: The new function's doc comment absorbed `build_default_tls_connector`'s documentation

**File:** `crates/nono-proxy/src/credential.rs:540-582`

**Issue:** `validate_substituted_url_path` and its `///` block were inserted between `build_default_tls_connector`'s doc comment and its `fn`. Rustdoc now attaches the TLS-connector paragraph to the url_path validator, and `build_default_tls_connector` is undocumented.

**Fix:** Move the function and its doc block above line 540, or below `build_default_tls_connector`.

### IN-02: The oauth2 no-leak tests satisfy the "non-empty capture" guard with a synthetic event

**File:** `crates/nono-proxy/src/oauth2.rs:1053-1058` (`log_like_refresh`)

**Issue:**
- Each test emits its own `warn!` containing the error text that was already asserted clean.
- `assert_clean`'s anti-vacuity guard is therefore always met by the test itself, not by production code.
- The capture still sees any real events from `exchange_assertion_for_token` internals, so it is not fully vacuous, but the guard proves nothing here. The production `get_or_refresh` warn path is acknowledged as untested.

**Fix:** Drive `SpiffeTokenCache::get_or_refresh` through a stub `fetch_token` once a seam exists. Until then, add a comment saying the guard is satisfied artificially.

### IN-03: The structural gate test picks the enclosing function with `rfind("\nasync fn ")`

**File:** `crates/nono-proxy/src/reverse.rs:5171-5176`

**Issue:** The exemption is decided by the nearest preceding `\nasync fn ` line. Some call sites would be exempted from the "followed by `check_host`" rule:
- a `resolve_upstream_target(` call inside a sync `fn`, a `pub(crate) async fn`, or an indented fn defined after one of the two helpers;
- a call inside a helper whose name merely starts with one of the helper prefixes.

**Fix:** Find the enclosing item by scanning for any `fn ` at line start (with optional visibility and `async`), and match the helper name exactly up to `(`.

### IN-04: Inconsistent error variants in `verify_stored_bundles`

**File:** `crates/nono-cli/src/profile_runtime.rs:329-337, 388-411`

**Issue:** The new coverage and binding failures use `PackageVerification`. A missing `artifact` / `bundle` / `digest` field, and a subject-digest mismatch, still use `PackageInstall`. Callers or diagnostics that branch on the variant will classify an equally tampered bundle differently depending on which field was corrupted.

**Fix:** Use `PackageVerification` for every trust-bundle content failure. Keep `PackageInstall` for I/O.

---

_Reviewed: 2026-10-15_
_Reviewer: Claude (gsd-code-reviewer)_
_Depth: standard_
