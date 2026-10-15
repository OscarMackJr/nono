# Phase 121: Proxy Path-Policy + Pack-Trust Fail-Closed - Pattern Map

**Mapped:** 2026-10-15
**Files analyzed:** 8 (6 modified, 1 new test module file, 1 new planning doc)
**Analogs found:** 7 / 8 (1 partial: nested sibling test module has no in-crate analog)

All locations are by symbol. Line numbers are indicative only and were true at mapping time. Describes fork behavior only (D-17).

## File Classification

| New/Modified File | Role | Data Flow | Closest Analog | Match Quality |
|---|---|---|---|---|
| `crates/nono-cli/src/profile_runtime.rs` (`verify_stored_bundles`, `verify_profile_packs`, new tests) | service/verifier + test | batch (iterate artifacts, file I/O, crypto verify) | itself: `verify_profile_packs` PackageVerification sites; tests `verify_profile_packs_requires_*` | exact |
| `crates/nono-cli/src/policy.rs` (`load_package_groups`, D-20) | service/loader | file-I/O, CRUD-merge | `verify_profile_packs` hash + bundle shape in `profile_runtime.rs` | role-match |
| `crates/nono-proxy/src/config.rs` (declare `#[cfg(test)] mod endpoint_regression;`, WR-03 in `RouteConfig::validate`) | config/validator | request-response (pure fn) | `RouteConfig::validate` itself (`validate_injected_header_name` calls) | exact |
| `crates/nono-proxy/src/config/endpoint_regression.rs` (NEW) | test (corpus) | transform (pure evaluators) | `config.rs` `mod tests` `wr01_gate_*` table-driven tests | role-match |
| `crates/nono-proxy/src/reverse.rs` (tests, D-21 seams, SPIFFE audit helper, WR-04 deletion, WR-05/I-3/I-4/WR-C/WR-D) | handler + tests | request-response, streaming | `ghsa_8r33_drive`, `wr02_tests::drive`/`assert_run_clean`, `s2p_tests` | exact |
| `crates/nono-proxy/src/oauth2.rs` (post-fetch seam for `exchange_jwt_assertion`, WR-D test) | service/client | request-response (HTTP token exchange) | `mod tests` `wr02_oauth2_error_body_not_logged` | exact |
| `crates/nono-proxy/src/credential.rs` (WR-03 load-time check in `CredentialStore::load`) | service/loader | CRUD (load secrets) | `CredentialStore::load` + `LoadedCredential` + `insert_for_test` | exact |
| `121-UPST13-DISPOSITION.md` (UPSEC-03 table, phase dir) | audit doc | n/a | `116-DIVERGENCE-LEDGER.md` "Uncovered-Window Finding" | role-match |

## Pattern Assignments

### `crates/nono-cli/src/profile_runtime.rs` (verifier, batch + file I/O)

**Analog:** `verify_profile_packs` and `verify_stored_bundles` in the same file.

**Fork error shape (copy for every new D-01/D-02/D-23 error)** - `verify_profile_packs`, lockfile-entry site:
```rust
let locked_pkg = lockfile.packages.get(pack_ref).ok_or_else(|| {
    nono::NonoError::PackageVerification {
        package: pack_ref.clone(),
        reason: format!(
            "pack '{}' has no lockfile entry - reinstall with: nono pull {} --force",
            pack_ref, pack_ref
        ),
    }
})?;
```
Same shape at the missing `.nono-trust.bundle` site and the missing `provenance.signer_identity` site, and at the signer-mismatch site inside `verify_stored_bundles` (uses `pack_ref.to_string()`).

**Existing skip hole to replace (D-01a)** - inside the `for entry in &entries` loop of `verify_stored_bundles`:
```rust
let safe_installed_path =
    validate_bundle_relative_path(installed_path, artifact_name, pack_ref)?;
let artifact_path = install_dir.join(safe_installed_path);
if !artifact_path.exists() {
    continue;            // becomes PackageVerification "... points at a missing path ('{}') - reinstall with: nono pull {} --force"
}
```
Keep `validate_bundle_relative_path` FIRST (CONTEXT canonical ref); missing-path check next; then binding (installed_path component-equal to artifact_name); then read-once + SHA256 vs `locked.sha256` and entry `digest`; then crypto. This order matters for D-04 message parity (RESEARCH "Ordering to preserve").

**Hash loop to share bytes with Sigstore check (D-01c)** - `verify_profile_packs`:
```rust
for (artifact_name, locked_artifact) in &locked_pkg.artifacts {
    let artifact_path = install_dir.join(artifact_name);
    ...
    let digest = Sha256::digest(&bytes);
    let hash = digest.iter().map(|b| format!("{b:02x}")).collect::<String>();
    if hash != locked_artifact.sha256 { return Err(PackageInstall(... "has been tampered with" ...)); }
}
```
Note it joins `artifact_name`; the signer check joins `installed_path`. The single caller is `verify_stored_bundles(&install_dir, &bundle_path, pack_ref, Some(pinned_signer))?;` (D-01b: add `&locked_pkg.artifacts` parameter; or keep the 4-arg signature and route tests through `verify_profile_packs`).

**Signer pin (do not change semantics):** `canonical_signer(uri)` strips `@ref` via `rsplit_once('@')`; compared on `canonical_signer(verified_uri.as_str()) != canonical_signer(pinned)`.

**Name-set check sketch (D-01b/D-02/D-23):** iterate `entries`, `BTreeSet::insert` for duplicate detection, reject names not in `locked.keys() + "package.json"`, then iterate `locked.keys()` and require each in the seen set; also require `"package.json"` seen (D-23). All before `load_production_trusted_root` / `load_bundle_from_str`.

**Test fixtures to reuse (in `mod tests`)** - located by symbol:
```rust
fn with_config_env<F, R>(f: F) -> R where F: FnOnce(&std::path::Path) -> R {
    let _guard = crate::test_env::lock_env();
    let tmp = tempfile::TempDir::new().expect("failed to create tempdir");
    let config_dir = tmp.path().canonicalize().expect("failed to canonicalize tempdir");
    let config_str = config_dir.to_str().expect("tempdir path is not valid UTF-8");
    // On Windows, APPDATA takes priority over XDG_CONFIG_HOME ... Set both
    let _env = crate::test_env::EnvVarGuard::set_all(&[
        ("XDG_CONFIG_HOME", config_str), ("APPDATA", config_str),
    ]);
    f(&config_dir)
}

fn create_pack_dir(config_dir: &std::path::Path, namespace: &str, name: &str) -> std::path::PathBuf {
    let install_dir = config_dir.join("nono").join("packages").join(namespace).join(name);
    std::fs::create_dir_all(&install_dir).expect("failed to create pack dir");
    install_dir
}

fn write_lockfile_with_artifact(pack_ref: &str, artifact_name: &str, artifact_bytes: &[u8]) {
    // sha2::Sha256 hex -> LockedArtifact { sha256, artifact_type: ArtifactType::Profile, installed_path: None }
    // LockedPackage { version, installed_at, pinned: false, provenance: Some(PackageProvenance{ signer_identity: "https://github.com/acme/repo/.github/workflows/release.yml@refs/tags/v1.0.0", ... }), artifacts }
    // Lockfile { lockfile_version: LOCKFILE_VERSION, registry, packages } -> crate::package::write_lockfile(&lockfile)
}
```
`write_lockfile_with_artifact` takes ONE artifact only; Wave 0 must add a multi-artifact variant (copy the body, loop over `(name, bytes)` pairs). Pack-level provenance with a signer is already present in the helper, so the signer-missing branch is passed.

**Existing test shape to copy for each new hole test:**
```rust
#[test]
fn verify_profile_packs_requires_trust_bundle_for_locked_pack() {
    let result = with_config_env(|config_dir| {
        let install_dir = create_pack_dir(config_dir, "acme", "widget");
        let artifact_bytes = br#"{"meta":{"name":"widget"}}"#;
        std::fs::write(install_dir.join("package.json"), artifact_bytes).expect("...");
        write_lockfile_with_artifact("acme/widget", "package.json", artifact_bytes);
        super::verify_profile_packs(&["acme/widget".to_string()], &Profile::default())
    });
    let err = result.expect_err("locked pack without trust bundle must fail verification");
    assert!(err.to_string().contains("missing .nono-trust.bundle"), "unexpected error: {err}");
}
```
New tests: `verify_stored_bundles_rejects_entry_with_unresolvable_installed_path` (D-04 name) and siblings `verify_stored_bundles_rejects_empty_bundle_for_locked_artifacts`, `..._rejects_locked_artifact_without_bundle_entry`, `..._rejects_duplicate_bundle_entries`, `..._rejects_entry_not_in_lockfile`, `..._rejects_installed_path_that_differs_from_artifact`, `..._requires_package_json_entry`. Route through the unchanged `verify_profile_packs` so the pre-change code compiles and fails behaviorally. Bundle fixtures use `"bundle": {}` (never reaches crypto).

**Cross-target gate:** this file contains `#[cfg(target_os = ...)]` blocks, so any plan touching it triggers the cross-target clippy gate in CLAUDE.md.

---

### `crates/nono-cli/src/policy.rs` - `load_package_groups` (D-20)

**Analog:** the verification pattern in `profile_runtime.rs` (hash + bundle + signer), plus the function's current shape.

**Current unverified load (the code to gate):**
```rust
pub fn load_package_groups(policy: &mut Policy) -> Result<()> {
    let lockfile = match package::read_lockfile() {
        Ok(lf) => lf,
        Err(_) => return Ok(()),     // note: swallows lockfile read errors
    };
    for package_key in lockfile.packages.keys() {
        let (namespace, name) = package_key.split_once('/').ok_or_else(|| {
            NonoError::PackageInstall(format!("invalid lockfile package key '{package_key}'"))
        })?;
        let groups_path = package::package_groups_path(namespace, name)?;
        if !groups_path.exists() { continue; }
        let content = std::fs::read_to_string(&groups_path).map_err(|e| NonoError::ConfigRead { path: groups_path.clone(), source: e })?;
        let groups: HashMap<String, Group> = serde_json::from_str(&content).map_err(|e| {
            NonoError::ConfigParse(format!("failed to parse {}: {e}", groups_path.display()))
        })?;
        for (group_name, group) in groups { /* collision check, insert */ }
    }
    Ok(())
}
```
Pattern to apply: before `serde_json::from_str`, run the same SHA256-vs-lockfile + Sigstore signer check bound to the same bytes (D-01c), failing with `NonoError::PackageVerification { package, reason }` + `nono pull <ref> --force` hint. Share one helper with `profile_runtime.rs` rather than copying (the verifier lives in `profile_runtime.rs` and is private; planner decides the extraction point). Imports in `policy.rs` use bare `NonoError` and `package::...`; `profile_runtime.rs` uses `nono::NonoError::...`.

**Gotchas for the planner:** `load_embedded_policy` caches in a `OnceLock` and calls `load_package_groups`; the D-20 test must call `load_package_groups(&mut policy)` directly on a fresh `Policy`. The `Err(_) => return Ok(())` arm swallows lockfile errors (a fail-open shape; planner decides whether D-20 reaches it). Env-var test pattern in policy.rs tests: `crate::test_env::ENV_LOCK.lock()` with poisoned-guard recovery + `EnvVarGuard::set_all` (see `policy.rs` tests near the `ENV_LOCK` uses). `with_config_env` lives only in `profile_runtime.rs` `mod tests` (private); a policy.rs test needs its own copy or a shared `test_env` helper.

---

### `crates/nono-proxy/src/config.rs` and NEW `crates/nono-proxy/src/config/endpoint_regression.rs`

**Sibling-file module declaration:** there is NO existing nested `#[cfg(test)] mod x;` in `nono-proxy`; `lib.rs` declares only top-level modules (`pub mod config;`, `mod redact;`, ...), and every test module is inline (`#[cfg(test)] mod tests { ... }`). Closest declaration analogs in the workspace, in `crates/nono-cli/src/main.rs`:
```rust
#[cfg(test)]
mod test_env;
...
#[cfg(test)]
mod cfg_test_regions;
```
For nono-proxy, declare in `config.rs` next to the existing test module:
```rust
#[cfg(test)]
mod endpoint_regression;     // file: crates/nono-proxy/src/config/endpoint_regression.rs
```
and in the new file start with `use super::*;` (existing inline module does `#[cfg(test)] #[allow(clippy::unwrap_used)] mod tests { use super::*; ... }` at `config.rs` "mod tests"). Child module reaches `pub(crate) fn normalize_path`, `pub(crate) fn path_is_ambiguous`, `pub(crate) fn forward_path_matches_policy` and private `resolve_dot_segments` through `super::*`. Add `#![allow(clippy::unwrap_used)]` equivalent (`#[allow(clippy::unwrap_used)]` on the module declaration, matching `mod tests`). Source-text drift tests that read `config.rs` via `split("#[cfg(test)]")` (see `capture.rs` and `reverse.rs` `wr01_production_text`) are unaffected as the new file is separate; check any that scan `src/**` for banned patterns.

**Evaluator signatures to loop over (D-05):**
```rust
// CompiledEndpointRules
pub fn is_allowed(&self, method: &str, path: &str) -> bool {
    if self.rules.is_empty() { return true; }
    if path_is_ambiguous(path) { return false; }
    let normalized = normalize_path(path);
    self.rules.iter().any(|r| (r.method == "*" || r.method.eq_ignore_ascii_case(method)) && r.matcher.is_match(&normalized))
}
// CompiledEndpointPolicy
pub fn evaluate<'a>(&'a self, method: &str, path: &str) -> EndpointPolicyOutcome<'a>
// ambiguity denial label: rule_label == "endpoint_policy.ambiguous_path"; order deny, approve, allow, default
```
Compile: `CompiledEndpointRules::compile(&[EndpointRule]) -> Result<Self,String>`, `CompiledEndpointPolicy::compile(Option<&EndpointPolicyConfig>, &[EndpointRule]) -> Result<Self,String>`.

**Table-driven literal-verdict style to copy** (existing `wr01_gate_rejects_divergent_wire_paths`):
```rust
let cases: &[(&str, &str, &str)] = &[
    // wire truncated at `#`
    ("http://h", "/v1/secrets#/../public/x", "/v1/secrets"),
    ...
];
for (base, req, wire) in cases {
    assert!(!forward_path_matches_policy(base, req, wire),
        "expected mismatch: base={base} req={req:?} wire={wire:?}");
}
```
Add a name and a `deny_by` field per row (RESEARCH "Suggested row format") and fold in the existing `ghsa_8r33_*` and `wr01_*` rows as seeds. Test-only third evaluator `endpoint_allowed` (`#[cfg(test)] fn endpoint_allowed(rules, method, path)`) and the CLI mirror `path_matches_endpoint_rules` in `crates/nono-cli/src/query_ext.rs` are outside D-05; the `query_ext.rs` one-test addition is Claude's-discretion.

**WR-03 (load-time):** add to `RouteConfig::validate` (called by `RouteStore::load`), following the existing pattern:
```rust
validate_injected_header_name(
    &format!("route '{route_label}': inject_header"),
    &self.inject_header,
)?;
...
if let Some(spiffe) = &self.spiffe { spiffe.validate(route_label)?; }
if let Some(capture) = &self.capture { capture.validate(route_label)?; }
Ok(())
```
Route label comes from `self.prefix.trim_matches('/')`; error messages name route and atom class only. Credential values are not visible in `RouteConfig` (they load in `credential.rs`), so the substituted-path check (D-22) belongs in `CredentialStore::load`; reuse `path_is_ambiguous`.

---

### `crates/nono-proxy/src/reverse.rs` (handler + tests)

**Forward-path gate (3 sites; do not duplicate its text):** one gate function:
```rust
fn resolve_upstream_target(route_upstream: &str, request_path: &str, upstream_url: &str)
    -> Result<Option<(UpstreamScheme, String, u16, String)>> {
    let (scheme, host, port, wire_path) = parse_upstream_url(upstream_url)?;
    if !crate::config::forward_path_matches_policy(route_upstream, request_path, &wire_path) {
        return Ok(None);
    }
    Ok(Some((scheme, host, port, wire_path)))
}
```
Callers: `handle_reverse_proxy`, `handle_spiffe_route`, `handle_spiffe_assertion_credential`; each denies via `deny_forward_path_mismatch(stream, ctx, service, method, matched_path)` (403, `NetworkAuditDenialCategory::EndpointPolicy`, reason `"endpoint_policy.forward_path_mismatch: ..."` built with `RedactedTarget`).

**D-21 seam analogs (functions split for testability):** `resolve_upstream_target` is already a split-out pure seam (parse + gate separated from I/O); `parse_upstream_url` is a private pure fn; `http_scheme_gate` (before credential mint) and `validate_phantom_token_in_path`/`transform_url_path` are free functions called from handlers. Test-only constructors already exist: `CredentialStore::insert_for_test` (`#[cfg(test)] pub fn insert_for_test(&mut self, prefix: String, cred: LoadedCredential)`), `RouteStore::from_loaded_routes` (`#[cfg(test)] pub(crate)`, Plan 113-05; referenced in a reverse.rs test comment), `route.rs` has a `#[cfg(test)]` helper near line 314. Use the same `#[cfg(test)]` constructor style for a SPIFFE-less managed route (D-21 Option B). The seam must not add a production path bypassing SPIFFE auth. Note `handle_spiffe_route` returns 503 on `managed_auth: None` before reaching the gate, and `SpiffeJwtSource` has only a live `connect` (`spiffe.rs`), so both SPIFFE handlers cannot be driven today.

**Structural test to preserve/extend** (`wr01_structural_all_upstream_parses_are_gated`):
```rust
let prod = wr01_production_text("reverse.rs");
let direct = prod.lines().filter(|l| l.contains("parse_upstream_url(") && !l.contains("fn parse_upstream_url")).count();
assert_eq!(direct, 1, "parse_upstream_url must be called only by resolve_upstream_target");
assert_eq!(prod.matches("Url::parse").count(), 1, ...);
// each resolve_upstream_target( site must be followed by check_host before the next site
assert!(sites >= 3, "expected >= 3 gated call sites, got {sites}");
```
`wr01_production_text` splits on the first `#[cfg(test)]`; the 3 sites are above that marker. If a seam is added in production text, it must stay above the first `#[cfg(test)]`.

**Nonblocking-listener helper (existing; replace the 500 ms window, D-12):** in `ghsa_8r33_drive`:
```rust
let origin = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
origin.set_nonblocking(true).unwrap();
let origin_port = origin.local_addr().unwrap().port();
let (accept_tx, accept_rx) = std::sync::mpsc::channel::<()>();
let stop = Arc::new(AtomicBool::new(false));
let acceptor = { ... std::thread::spawn(move || { loop { match origin.accept() {
    Ok((conn, _)) => { let _ = accept_tx.send(()); drop(conn); return; }
    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => { std::thread::sleep(10ms); }
    Err(_) => return,
}}})};
...
let window = if expect_origin { Duration::from_secs(5) } else { Duration::from_millis(500) };  // WR-05: timing inference to remove
let was_accepted = accept_rx.recv_timeout(window).is_ok();
```
This is the ONLY `set_nonblocking` use in `nono-proxy`. Replacement (RESEARCH, MEDIUM confidence): keep the nonblocking `std::net::TcpListener`, drop the acceptor thread for the negative case; after `handle_reverse_proxy` returns and the client response is read, call `origin.accept()` once; `Err(WouldBlock)` is zero accepts. Keep the 5 s wait only for the forwarded (positive) case. Other listener patterns (not nonblocking): `tokio::join!(TcpStream::connect(addr), listener.accept())` in the harnesses; std blocking listener thread loop in `oauth2.rs` `wr02_oauth2_error_body_not_logged`; `s2p_tests` uses `tokio::time::timeout(GUARD, listener.accept())` in `assert_plain_origin_served`.

**`wr02_tests` harness (WR-C, WR-D):** helpers to extend, not duplicate:
```rust
fn pct_all(s: &str, upper: bool) -> String { s.bytes().map(|b| if upper { format!("%{b:02X}") } else { format!("%{b:02x}") }).collect() }

async fn drive(mode: InjectMode, request_path: &str, require_auth: bool, endpoint_rules: Vec<EndpointRule>) -> Run {
    ...
    let remaining_header = b"Host: localhost\r\n\r\n";   // hardcoded; add a header parameter for auth-failure tests
    ...
}

fn assert_run_clean(run: &Run, events: &cap::Events, needles: &[&str]) {
    cap::assert_clean(events, needles);
    let audit_dump = format!("{:?}", run.audit);
    for n in needles {
        assert!(!audit_dump.contains(n), "{n:?} leaked into audit: {audit_dump}");
        assert!(!run.response.contains(n), "{n:?} leaked to client");
        if let Err(e) = &run.result { assert!(!e.to_string().contains(n), "{n:?} leaked in error: {e}"); }
    }
}
```
Test shape: `let (events, _guard) = cap::install();` then `let run = drive(InjectMode::UrlPath, &format!("/svc/bot{PHANTOM}/getMe"), true, vec![]).await;` then `assert_run_clean(&run, &events, &[REAL, PHANTOM]);` (see `wr02_log_capture_url_path`, `wr02_pattern_mismatch_error_lacks_phantom`). Constants `PHANTOM`, `REAL`; `target(upstream, path, phantom)` wraps `RedactedTarget`. `wr02_capture` (`pub(crate) mod wr02_capture`, shared with `oauth2.rs` tests via `crate::reverse::wr02_capture::{install, snapshot, assert_clean}`) uses current-thread `#[tokio::test]`.

**RedactedTarget audit paths (WR-D):** `RedactedTarget { upstream, path, phantom }` is built in `handle_spiffe_route`, `handle_spiffe_assertion_credential`, `deny_forward_path_mismatch`, and via `crate::redact::{path_target, strip_userinfo, RedactedTarget}` import. Extract a helper used by both SPIFFE sites and unit-test it with the `wr02_redacted_target_masks_secrets` style (`assert_eq!(out, "/v1/[phantom]/x")`).

**WR-04 deletion targets (`mod tests`):** `wr01_segments`, `wr01_wire_segments`, `wr01_corpus`, `wr01_differential_gate_vs_matcher_and_url_crate`; keep `wr01_differential_hard_coded_exploits_rejected` and the structural tests.

**s2p tests (WR-05/I-3/I-4):** `connect_err(...) -> (ProxyError, Duration)` helper wraps `connect_upstream` in a timeout and returns `elapsed`; three sites assert `elapsed < Duration::from_secs(2)` (`s2p_connect_http_refuses_non_loopback_resolved_set`, `s2p_connect_http_refuses_hostname_without_resolution`, `s2p_e2e_http_non_loopback_literal_refused_before_connect`). I-3 site to convert:
```rust
let Ok(listener) = TcpListener::bind("[::1]:0").await else {
    eprintln!("s2p_e2e_http_ipv6_loopback_route: skipped, cannot bind [::1]");
    return;
};
```
(becomes `panic!` unless `NONO_TEST_SKIP_IPV6` is set, in which case a loud `SKIPPED` line). Env var is read-only in the test; no mutation, so no save/restore needed. Assertion on audit reason `UpstreamConnectFailed` containing `"refusing insecure http upstream"` is the existing evidence pattern to keep.

---

### `crates/nono-proxy/src/oauth2.rs` (service/client, request-response)

**Analog:** `mod tests` in the same file, `wr02_oauth2_error_body_not_logged`.

```rust
let (events, _guard) = crate::reverse::wr02_capture::install();
let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
let port = listener.local_addr().unwrap().port();
let server = std::thread::spawn(move || {
    use std::io::{Read, Write};
    for _ in 0..2 {
        let Ok((mut conn, _)) = listener.accept() else { return; };
        let mut buf = [0u8; 4096];
        let _ = conn.read(&mut buf);
        let body = r#"{"error":"invalid_client","detail":"SECRET-BODY"}"#;
        let _ = conn.write_all(format!("HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).as_bytes());
    }
});
let cache = wr02_cache(&format!("http://127.0.0.1:{port}/token"));
let err = exchange_token(&cache.config, &cache.tls_connector).await.expect_err("400 must fail");
let msg = err.to_string();
assert!(msg.contains("400"), ...); assert!(!msg.contains("SECRET-BODY"), ...);
...
crate::reverse::wr02_capture::assert_clean(&events, &["SECRET-BODY"]);
```
Fixture helpers: `wr02_cache(token_url)` builds an `OAuth2TokenCache` with `client_id`/`client_secret`/`scope` and `wr02_connector()`. Loopback `http://127.0.0.1:<port>/token` is permitted by `validate_token_url_scheme`.

**Seam for D-15:** `exchange_jwt_assertion` fetches the SVID first via the live `jwt_source.fetch_token`, so split the post-fetch half into a function taking `(assertion: Zeroizing<String>, spiffe_id, token_url, extra_params, tls_connector)`, mirroring how `exchange_token` is already independently callable by the existing tests. Error text uses `parse_token_response(json) -> Result<(Zeroizing<String>, Duration)>`; new tests assert the error text and `wr02_capture` events lack the assertion/token, one per error site (`invalid token_url`, status-only message, parse error).

---

### `crates/nono-proxy/src/credential.rs` (service/loader, WR-03)

**Analog:** `CredentialStore::load` and its `LoadedCredential`.
```rust
pub raw_credential: Zeroizing<String>,                     // redacted in Debug: .field("raw_credential", &"[REDACTED]")
...
raw_credential: secret,                                    // set inside load after load_secret_by_ref
#[cfg(test)]
pub fn insert_for_test(&mut self, prefix: String, cred: LoadedCredential) { ... }
```
Add the D-22 substituted-path check in `load`, after the secret is read and before storing: build `probe = replacement.replace("{}", &secret)` (replacement defaults to the pattern when absent, as in `transform_url_path`) and reject via the crate's config error if `path_is_ambiguous(&probe)` or the substitution adds a segment (credential contains `/`... per D-22 only if it adds a new path segment, so base64 tokens with `/` still pass; planner must reconcile with RESEARCH Open Question 3). Error text names route and atom class only, never the credential. Tests: `credential.rs` `mod tests` (constructs `LoadedCredential { raw_credential: Zeroizing::new("sk-secret-12345".to_string()), .. }`), plus `cred(mode)` shape in `wr02_tests`.

---

### UPSEC-03 disposition table (planning doc)

**Analog:** `.planning/phases/116-tool-sandbox-divergence-audit-disposition-adr/116-DIVERGENCE-LEDGER.md` "Uncovered-Window Finding" and the review doc `261014-jtz-UPST13-FEATURE-REVIEW.md` Section 2.B. Verify symbol-level using the RESEARCH 12-row table (5 PRESENT: #1127, #1225, #1243, #1207, #1210; 1 PARTIAL: #983; 6 ABSENT). The validation grep in RESEARCH counts rows beginning with ``| ` ``; keep that row prefix format.

## Shared Patterns

### Fail-closed pack error type
**Source:** `verify_profile_packs` / `verify_stored_bundles` in `profile_runtime.rs`
**Apply to:** every new D-01/D-02/D-20/D-23 error
`nono::NonoError::PackageVerification { package: pack_ref.clone(), reason: format!("... - reinstall with: nono pull {} --force", pack_ref) }`. Pre-existing `PackageInstall` sites inside `verify_stored_bundles` may stay.

### Test env isolation
**Source:** `with_config_env` (`profile_runtime.rs` `mod tests`), `crate::test_env::{lock_env, ENV_LOCK, EnvVarGuard::set_all}` (module declared `#[cfg(test)] mod test_env;` in `main.rs`)
**Apply to:** all pack/lockfile/groups tests. Set both `XDG_CONFIG_HOME` and `APPDATA`. Never read the real `%APPDATA%\nono\packages\lockfile.json` (stale `acme/widget` fixture).

### No-secret-in-output assertions
**Source:** `wr02_capture` (`reverse.rs`, `pub(crate) mod`) + `assert_run_clean` + `RedactedTarget`
**Apply to:** WR-C, WR-D, WR-03 error text, D-15 per-site tests. Capture with current-thread `#[tokio::test]`, assert on error text, audit dump, response, and tracing events.

### Test lint allowances
**Source:** `config.rs` `mod tests`: `#[cfg(test)] #[allow(clippy::unwrap_used)] mod tests`; `reverse.rs` test modules use `.unwrap()`; `profile_runtime.rs` tests use `.expect("...")`.
**Apply to:** the new `endpoint_regression` module (put `#[allow(clippy::unwrap_used)]` on the declaration) and any new test module in `nono-proxy`. Non-test code stays `unwrap`-free.

### Test selectors (a wrong one passes with 0 tests)
Real package names `nono-sandbox-cli` (no lib target: use `--bin nono`), `nono-sandbox-proxy` (`--lib`). Quick runs: `cargo test -p nono-sandbox-cli --bin nono -- profile_runtime::tests::verify_` and `cargo test -p nono-sandbox-proxy --lib -- config::endpoint_regression config::tests:: reverse::`. Require "running N tests" with N >= 1.

### Perturbation hazard
Commit all planned work first; run each revert sequentially; restore with `git checkout -- <file>`; nothing else edits `crates/` during a run (D-10).

## No Analog Found

| File | Role | Data Flow | Reason |
|---|---|---|---|
| `crates/nono-proxy/src/config/endpoint_regression.rs` (declaration form only) | test module | transform | No nested sibling-file `#[cfg(test)] mod x;` exists in `nono-proxy`; only root-level analogs in `nono-cli/src/main.rs` (`test_env`, `cfg_test_regions`). Rust 2018 `config.rs` + `config/endpoint_regression.rs` layout is valid; no `config/` directory exists yet. |
| Genuinely signed pack fixture (positive path) | test fixture | n/a | None in repo (only a real Fulcio cert test in `crates/nono/src/trust/bundle.rs`). Record as manual-UAT in VERIFICATION (Claude's Discretion). Note `crates/nono-cli/tests/offline_verify_extended_trust_bundle.rs` holds a COPY of `validate_bundle_relative_path`; do not use it as evidence. |
| SPIFFE-driven end-to-end harness (gate sites 2 and 3) | test seam | request-response | `handle_spiffe_route` / `handle_spiffe_assertion_credential` need a live SPIRE source; D-21 requires a new `#[cfg(test)]` seam, modeled on `insert_for_test` / `from_loaded_routes`. |

## Metadata

**Analog search scope:** `crates/nono-proxy/src/`, `crates/nono-cli/src/` (`profile_runtime.rs`, `policy.rs`, `main.rs`, `package.rs`)
**Files scanned:** about 14 read or grepped
**Pattern extraction date:** 2026-10-15
