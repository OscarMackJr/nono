# Phase 122: Network Filter + Credential-Route Hardening - Pattern Map

**Mapped:** 2026-10-16
**Files analyzed:** 22 (new/modified, grouped by work item A..H from RESEARCH file-overlap map)
**Analogs found:** 20 / 22 (2 with no in-repo analog: sigstore golden fixture, WFP pure range-check fn)

D-23..D-27 override RESEARCH where they differ: #1497 ALREADY SAFE (characterization tests, D-04 exception); D-09 not applied on `external.rs` (name-only); #1766 SKIP, #1686 DEFER, #1606 SKIP, #1913 ALREADY PRESENT; #1789 ADAPTED (add `verify_profile_packs` gate, no new data model); #1428 limits in `ProxyConfig`/profile, not `RouteConfig`; sigstore 0.15.0 first, then 0.14.0.

## File Classification

| New/Modified File | Role | Data Flow | Closest Analog | Match Quality |
|---|---|---|---|---|
| `crates/nono/src/net_filter.rs` (normalize_host, entry grammar, check_name/check_resolved, fallible ctors) | utility + model | transform | itself (`HostFilter`, :96-278) + `config.rs` `validate_url_path_templates` for load-error style | exact (same file) |
| `crates/nono/Cargo.toml` (+`idna = "1.1"`) | config | n/a | existing `url` dep line | role-match |
| `crates/nono-proxy/src/filter.rs` (`check_host_with_resolver`, pre-DNS order) | service | request-response | itself (`check_host` :79-119) | exact |
| `crates/nono-proxy/src/config.rs` (`validate_no_proxy_*`, `ALWAYS_DENIED_HOSTS`) | utility | transform | `validate_url_path_templates` (:1118-1155) | role-match |
| `crates/nono-proxy/src/config/endpoint_regression.rs` -> new host-normalization corpus (sibling file, e.g. `host_regression.rs`) | test | transform | `endpoint_regression.rs` | exact |
| `crates/nono-proxy/src/external.rs` (name-only gate, D-24) | service | request-response | `filter.rs::check_host_with_ips` (:121-126, no-DNS path) | role-match |
| `crates/nono-proxy/src/server.rs` (`start`, fallible ctor, `enable_network_audit`) | service | request-response | itself (:626-636) | exact |
| `crates/nono-proxy/src/oauth2.rs` (#1976 chunked body helper; #1913 regression test) | service | request-response | `reverse.rs::decode_chunked_body` (:2052) + `oauth2.rs` :231-238 / :665-673 | role-match |
| `crates/nono-proxy/src/{config,route,reverse,credential}.rs` + new `rate_limit.rs` (#1428) | middleware | request-response | `credential.rs::validate_substituted_url_path` (load-error, no-leak) | role-match (no rate-limit analog) |
| `crates/nono/src/capability.rs` (port-range checks, 2 sites) | model | CRUD (builder) | itself :1164-1173, tests :2896-2928 | exact |
| `crates/nono-cli/src/bin/nono-wfp-service.rs` (refuse ill-formed range, `Result` spec builder) | service | batch | itself :1576-1605, tests :2100-2137 | exact |
| `crates/nono-cli/src/network_policy.rs` (`expand_proxy_deny/allow`, D-12 fatal) | utility | transform | itself :395-408 | exact |
| `crates/nono-cli/src/proxy_runtime.rs` (#1392 hard error; #1497 characterization; internal `plain_hosts` port strip) | controller | request-response | itself :180-201 (block_wins warn path) | exact |
| `crates/nono-cli/src/proxy_command.rs` (#1789 `verify_profile_packs` gate) | controller | request-response | `profile_runtime.rs` :1025-1037 call site | exact |
| `crates/nono-cli/src/profile_runtime.rs` (`verify_profile_packs` -> `pub(crate)`) | utility | request-response | itself :97 | exact |
| `crates/nono-cli/src/query_ext.rs`, `sandbox_prepare.rs`, `profile/mod.rs`, `profile_cmd.rs` (D-06 fatal load) | controller | request-response | `profile/mod.rs::validate_profile_no_proxy` (:~1719) | role-match |
| `.cargo/audit.toml`, `Cargo.lock` (NETH-06) | config | n/a | existing `audit.toml` | exact |
| `crates/nono/tests/` golden sigstore test + fixtures + `.SOURCE` note | test | file-I/O | `crates/nono/tests/fixtures/trust-root-frozen.json` consumers (`trust/bundle.rs:1229`, `trust/mod.rs:91`) | partial |
| `crates/nono/src/trust/{bundle,signing}.rs`, `crates/nono-cli/src/{trust_*,package_cmd,profile_runtime}.rs`, `tools/sign-fixture`, `../nono-py/src/override.rs` (NETH-07) | service | transform | RESEARCH "State of the Art" table (edit sites) | mechanical |
| `122-PERTURBATION-EVIDENCE.md` | doc | n/a | `121-PERTURBATION-EVIDENCE.md` | exact |

## Pattern Assignments

### Shared: fail-closed load-time error style (all new validators: D-05, D-06, D-12, D-14, D-16)

**Analog:** `crates/nono-proxy/src/credential.rs` `validate_substituted_url_path` (lines 567-598) and `crates/nono-proxy/src/config.rs` `validate_url_path_templates` (lines 1118-1155).

Rules to copy: error names the route/entry and the CLASS, never the secret; message ends with the remedy and "refusing to load/start"; every rejection is an `Err`, never a drop.

```rust
// credential.rs:572-579
if secret.contains('/') {
    return Err(ProxyError::Credential(format!(
        "route '{route_label}': credential contains '/', which is not allowed in \
         url_path inject mode (...); use a base64url-encoded credential or inject_mode 'header'; \
         refusing to load"
    )));
}
```
```rust
// config.rs:1138-1141
if !probe.starts_with('/') {
    return Err(route_config_error(format!(
        "route '{route_label}': {field} must start with '/'; refusing to start"
    )));
}
```
Apply to: D-06 malformed entry (name the entry, since entries are policy not secrets), D-12 (`host:port` in allow list: name entry + "use the bare host; port-scoped allow is not supported"), D-14 bad rate-limit config (route id only), D-16 #1392 (name both flags + fix). Core-library errors use `NonoError::ConfigParse(String)` (see `capability.rs:1166`); proxy crate uses `ProxyError::Config`/`route_config_error`.

---

### `crates/nono/src/net_filter.rs` (utility/model, transform)

**Analog:** itself. Reuse structure; replace infallible constructors with `try_*` (Pattern 4 in RESEARCH).

**Current lowercase-only matching to replace** (lines 224-243):
```rust
pub fn check_host(&self, host: &str, resolved_ips: &[IpAddr]) -> FilterResult {
    let lower_host = host.to_lowercase();
    if self.deny_hosts.contains(&lower_host) {
        return FilterResult::DenyHost { host: host.to_string() };
    }
    for suffix in &self.deny_suffixes {
        if lower_host.ends_with(suffix.as_str()) && lower_host.len() > suffix.len() {
            return FilterResult::DenyHost { host: host.to_string() };
        }
    }
    for ip in resolved_ips { if is_link_local(ip) { return FilterResult::DenyLinkLocal { ip: *ip }; } }
    if self.allowed_hosts.is_empty() && self.allowed_suffixes.is_empty() {
        if self.strict { return FilterResult::DenyNotAllowed { host: host.to_string() }; }
        return FilterResult::Allow;
    }
    ...
```
Split into `check_name` (steps 1, 1b, strict/allowlist 3-6, no IPs) and `check_resolved` (link-local + metadata IP); keep `check_host(host, ips)` as composition (callers: `query_ext.rs:268-273`, `machine_policy.rs` tests). Deny (bare and port-scoped) is evaluated before allowlist (D-13).

**Entry parsing to replace** (lines 140-148, 196-203): `strip_prefix('*')` turns `*evil.com` into suffix `evil.com`; new grammar must require `*.` + valid domain or bare `*`.

**Metadata list to export as single `pub const`** (lines 98-102), then consumed by `nono-proxy` (merge with `config.rs:482` `ALWAYS_DENIED_HOSTS`, which additionally has `fd00:ec2::254`):
```rust
const DENY_HOSTS: &[&str] = &["169.254.169.254", "metadata.google.internal", "metadata.azure.internal"];
```
Normalizer recipe and measured idna behaviour: RESEARCH Pattern 1 and the "Measured idna 1.1.0" table (use `Uts46::to_ascii` + `AsciiDenyList::URL`; explicit control/whitespace rejection first; strip exactly one trailing dot AFTER idna; `url::Host::parse` for numeric IPv4). Normalized string is what is matched AND resolved.

Tests: existing module has 30 tests (`cargo test -p nono-sandbox --lib net_filter`); add RED-first cases in same module.

---

### `crates/nono-proxy/src/filter.rs` (service, request-response)

**Analog:** itself. Pre-DNS reorder site is lines 79-119.

**Current (DNS before allowlist; DNS failure yields empty vec, verdict stands):**
```rust
// filter.rs:92-106
let addr_str = format!("{}:{}", host, port);
let resolved: Vec<SocketAddr> = match tokio::net::lookup_host(&addr_str).await {
    Ok(addrs) => addrs.collect(),
    Err(e) => { debug!("DNS resolution failed for {}: {}", host, e); Vec::new() }
};
let resolved_ips: Vec<IpAddr> = resolved.iter().map(|a| a.ip()).collect();
let result = proxy_metadata_filter_result(host, &resolved_ips)
    .unwrap_or_else(|| self.inner.check_host(host, &resolved_ips));
```
**Keep** (rebinding guard, lines 108-118): `resolved_addrs` returned only on allow.
**Keep** public `check_host(&self, host, port)` name/signature and the literal `ctx.filter.check_host(` call text: `crates/nono-proxy/tests/spiffe_integration.rs:246-291` source-scans for it.
**Seam (Claude's discretion, RESEARCH recommends):** `check_host_with_resolver(host, port, resolve: FnOnce(String) -> Fut)`; `check_host` delegates with a `tokio::net::lookup_host` closure. Recording-resolver test shape: RESEARCH "Recording-resolver test (shape)". Existing sync tests to extend are in `mod tests` (:153+), using `check_host_with_ips` with `Ipv4Addr` fixtures and `#[allow(clippy::unwrap_used)]` on the test module.
**Constructors** (lines 31-67) wrap `HostFilter::new/new_strict/allow_all/with_denied_hosts`; migrate to the fallible versions (`Result`).
**D-09:** after `check_name` admits, a lookup error or empty address list returns a deny with an explicit resolution-failure reason; `connect.rs:100-114` 502 branch stays as unreachable-by-construction defence in depth (keep its audit write).

---

### `crates/nono-proxy/src/config/endpoint_regression.rs` -> new host-normalization corpus (test, transform)

**Analog:** `crates/nono-proxy/src/config/endpoint_regression.rs` (616 lines; module doc :1-11, `Row` :24-31, constructors `deny`/`permit` :41-70, `corpus()` :72, loop-over-rows tests, agreement test, gate rows :454-592).

Pattern to copy:
```rust
// :24-31, 41-55 (adapt: Row { name, entry_or_host, port, allow, deny_by })
struct Row { name: &'static str, rules: ..., method: &'static str, target: &'static str, allow: bool, deny_by: Option<DenyBy> }
fn deny(name: &'static str, rules: ..., target: &'static str, by: DenyBy) -> Row { ... }
```
Rules from its module doc: every verdict is a hand-derived LITERAL (no helper computes the expected value); rows built so the allow rule WOULD match the normalized form, so removing the control flips deny to allow. Run the table against both evaluators (`HostFilter::check_name` and `ProxyFilter::check_host_with_ips`/resolver path) with an agreement assertion. Add a "literals equal real crate output" test like `gate_wire_literals_equal_url_crate_output` (:597-616) asserting punycode literals equal `idna` output. Hook into the module the way the existing file is declared (`use super::*;` at :13, declared from `config.rs`); decide sibling-file vs `mod` declaration by reading how `endpoint_regression` is declared in `config.rs`.

---

### `crates/nono-proxy/src/config.rs` `validate_no_proxy_entry` (:177) / `validate_no_proxy_host_pattern` (:399) (utility, transform)

**Analog:** `validate_url_path_templates` (:1118-1155) for error style; behaviour change: call core `normalize_host` (D-07). Note pitfall: `normalise_no_proxy_host` (:439-442) only lowercases/brackets and hard-errors on trailing dot (:439); after change they must agree with enforcement (trailing dot normalizes, not rejects). `ALWAYS_DENIED_HOSTS` (:482) replaced by the core export.

---

### `crates/nono-proxy/src/external.rs` (service, request-response) - D-24

**Analog:** `ProxyFilter::check_host_with_ips` (`filter.rs:121-126`) shows the no-DNS path. Add `check_name_only(host, port)` (normalize, deny list, metadata; no `lookup_host`, no D-09 deny) and call it at `external.rs:130` instead of `check_host`.

---

### `crates/nono-proxy/src/oauth2.rs` (#1976, #1913) (service, request-response)

**Analog:** `crates/nono-proxy/src/reverse.rs::decode_chunked_body` (:2052, bounded, tested) and chunk-flag parse at `reverse.rs:2108-2131`. Both `exchange_token` (:264-292) and `exchange_jwt_assertion` (:696-725) need one shared response-body helper honouring `Transfer-Encoding: chunked`, keeping `MAX_TOKEN_RESPONSE`, never echoing the body in errors (existing no-echo tests: `wr02_oauth2_error_body_not_logged`, `wr02_jwt_assertion_error_status_body_not_echoed`). #1913: query kept already (`oauth2.rs:665-673` mirrors :231-238); add ONE regression test (D-23/D-26 D-04 exception).

---

### `crates/nono-proxy/{config,route,reverse,credential,server}.rs` + new `rate_limit.rs` (#1428) (middleware, request-response)

**Analog (load-error + no-leak):** `credential.rs:567-598` above; no-leak tests/needles from 121: `reverse::wr02_tests::*` (`wr02_audit_reason_lacks_phantom`, `wr02_redacted_target_masks_secrets`) and `redact::wr0ab_tests::*`. No token-bucket analog exists in repo (`RouteRateLimiter` 0 hits). Keep `ProxyConfig` additions `#[serde(default)]` (nono-py builds it with `..Default::default()`, `policy.rs:357`). Do NOT add a field to `RouteConfig` (62 literals + nono-py E0063; D-26). Deny reason carries route id only.

---

### `crates/nono/src/capability.rs` (model, builder CRUD) - NETH-04

**Analog:** itself. Two sites: `allow_localhost_port_range` (:1164) and `add_localhost_port_range` (:1348).
```rust
// :1164-1173
pub fn allow_localhost_port_range(mut self, start: u16, end: u16) -> Result<Self> {
    if start == 0 {
        return Err(NonoError::ConfigParse(
            "port range starting at 0 is invalid; port 0 has no defined meaning in a range".to_string(),
        ));
    }
    self.localhost_port_ranges.push((start, end));
    Ok(self)
}
```
Add `end == 0` and `end < start` checks with distinct `ConfigParse` messages (see RESEARCH "Port-range validation"); `start == end` stays valid. Update doc comments at :1161 and :1347.
**Tests** (copy shape, :2896-2928): `test_localhost_port_range_rejects_zero_start` asserts `matches!(err, NonoError::ConfigParse(_))` for builder and mutable forms; add `..._rejects_zero_end`, `..._rejects_inverted`, `..._accepts_single_port` both forms. Selector: `cargo test -p nono-sandbox --lib capability::tests::test_localhost_port_range`. Cfg-gated Unix lines exist in this file: cross clippy required.

---

### `crates/nono-cli/src/bin/nono-wfp-service.rs` (service, batch) - NETH-04 emitter

**Analog:** itself, `FWP_RANGE0` construction at :1576-1605. Comment at :1577-1580 (T-110-16 "trust the already-validated tuple") documents the opposite of D-19 and must be rewritten.
```rust
PortCondition::RemoteRange(start, end) | PortCondition::LocalRange(start, end) => {
    // T-110-16: trust the already-validated (start, end) tuple as received ...
    range = FWP_RANGE0 {
        valueLow:  FWP_VALUE0 { r#type: FWP_UINT16, Anonymous: FWP_VALUE0_0 { uint16: start } },
        valueHigh: FWP_VALUE0 { r#type: FWP_UINT16, Anonymous: FWP_VALUE0_0 { uint16: end } },
    };
```
Add refusal (`start == 0 || end == 0 || end < start`) returning `Err(String)`; `build_policy_filter_specs` (:1242) returns `Vec` today, change to `Result<Vec<_>, String>` and propagate at `install_wfp_policy_filters` (:1697, already `Result<_, String>`; transaction drops uncommitted on `?`).
**Tests** (copy, :2098-2137): `#[cfg(target_os = "windows")] #[test]` with `WfpRuntimeActivationRequest { localhost_port_ranges: vec![(..)], ..sample_request() }` then `build_policy_filter_specs(&request, "nono-out", "nono-in")`. Run: `cargo test -p nono-sandbox-cli --bin nono-wfp-service port_range` (Windows host only). If feasible extract the range check as a pure non-cfg fn so Linux/macOS also test it. No analog for the pure fn.

---

### `crates/nono-cli/src/network_policy.rs` (utility, transform) - D-11/D-12

**Analog:** itself, `expand_proxy_deny` strips ports today (:401-408):
```rust
// Strip optional :port suffix — the proxy host filter matches hostnames only ...
let host = entry.rsplit_once(':')
    .and_then(|(h, p)| p.parse::<u16>().ok().map(|_| h))
    .unwrap_or(entry.as_str());
result.push(host.to_string());
```
Deny side must preserve `host:port` / `*.d:port` / `[v6]:port`. Allow side (`expand_proxy_allow` :372-377 strip; `collect_allow_domain_port_warnings` :498-513; `sandbox_prepare.rs:20-25` warning; tests ~:1321, :1337) becomes a fatal error. Add a unit test sweeping the whole embedded policy for `:port` entries (none exist today).

---

### `crates/nono-cli/src/proxy_runtime.rs` (controller) - #1392, #1497

**Analog:** itself, `block_wins` warn path (:180-201):
```rust
let would_activate = ... || upstream_proxy.is_some() || !prepared.custom_credentials.is_empty();
let block_wins = args.block_net || (prepared.profile_network_block && !would_activate);
if block_wins {
    if would_activate { warn!("--block-net is active; ignoring proxy configuration ..."); ...eprintln!("  [nono] Warning: --block-net overrides proxy/credential settings. ..."); }
    return Ok(NetworkIntent::BlockAll);
}
```
Replace only the upstream-proxy + block-net case with `Err(NonoError::...)` naming `--block-net` and `--upstream-proxy` (and profile equivalents `network.block`/`upstream_proxy`) plus fix; keep warn for allow_domain/credentials (RESEARCH). Existing test module: `cargo test -p nono-sandbox-cli --bin nono proxy_runtime::` (31). #1497: two green-pre-change characterization tests (credential-only stays allow-all; credential upstream not auto-added), documented D-04 exception. Pitfall: `:389-396` pushes `route.upstream.strip_prefix("https://")` (may include `:port`) into `plain_hosts`; strip the port there or D-12 fatal trips on internal entries.

---

### `crates/nono-cli/src/proxy_command.rs` + `profile_runtime.rs` (controller) - #1789 gate

**Analog:** `profile_runtime.rs` run-path call:
```rust
// profile_runtime.rs:1032-1037
} else {
    verify_profile_packs(&packs_to_verify, &profile)?;
    if !packs_to_verify.is_empty() && !silent { eprintln!("  Verified {} pack(s)", packs_to_verify.len()); }
}
```
Target insertion: `proxy_command.rs:119-136` right after `let loaded = profile::load_profile(name)?;` and BEFORE reading `net.custom_credentials` / `allow_domain`. Change `fn verify_profile_packs` (profile_runtime.rs:97) to `pub(crate)`. Signature: `fn verify_profile_packs(packs: &[String], profile: &profile::Profile) -> crate::Result<()>`.
**Test analog** (profile_runtime.rs:1485-1496): `with_config_env(|config_dir| { create_pack_dir(config_dir, "acme", "widget"); verify... })` then `result.expect_err(..)` and `err.to_string().contains("no lockfile entry")`. Reuse helpers (`with_config_env`, `create_pack_dir`, `write_lockfile_with_artifact`, `manifest_json`) by making them visible or duplicating; env-var tests must save/restore (CLAUDE.md). Verify the `proxy_command::` selector runs >= 1 test before relying on it.

---

### Profile / CLI / daemon fatal-load entry points (D-06)

**Analog:** `crates/nono-cli/src/profile/mod.rs` `validate_profile_no_proxy` (~:1719) and `validate_profile_custom_credentials` (:1640): extend the same validation step so `nono profile validate` also fails. Entry-point table: RESEARCH "Entry points for fatal load errors". Last choke point: `nono_proxy::server::start` (`server.rs:626-636`) returns `Err`; `nono-agentd` must abort startup on that error.

---

### sigstore golden fixture + bump (NETH-07)

**Analog (fixture location and loading):** `crates/nono/tests/fixtures/trust-root-frozen.json`, loaded via `.join("trust-root-frozen.json")` at `crates/nono/src/trust/bundle.rs:1229` and `trust/mod.rs:91`; cli tests `keyless_verify.rs:56`, `keyless_sign.rs:68`. No `.SOURCE` note convention exists in the repo (find found none outside `.claude/skills/spike-findings-nono/sources`), so the new `.SOURCE` file is a new convention: record tool version (0.8.0), command, date, public key, license (Apache-2.0 for sigstore-rust test data). New golden test goes in `crates/nono/tests/` (existing files `manifest_types.rs`, `capability_manifest_schema.rs` show integration-test layout). Edit sites for 0.15: RESEARCH "State of the Art" table (`bundle.rs:437,490,702,747,1010`, `signing.rs:245,255-262,525,540-546`, `trust_refresh.rs:58,342,369`, `trust_cmd.rs:423-435,1060,1255,1569`, `package_cmd.rs:748`, `profile_runtime.rs:641`, `trust_scan.rs:577,1075`, `tools/sign-fixture/src/main.rs:139`, nono-py `src/override.rs`). Pitfall 10: features become `["tuf", "aws-lc-rs"]` under `default-features = false`. Non-exhaustive match arms must fail closed (error), never default.

---

### `122-PERTURBATION-EVIDENCE.md` (doc)

**Analog:** `.planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-PERTURBATION-EVIDENCE.md`. Format to copy:
- H1 title with plan and scope; `## Protocol` bullets: preflight `git status --porcelain crates/` empty before every row; one scratch edit per row located by symbol; tests run, red names captured, `git checkout -- <file>`, status re-checked ("restored").
- Selector stated per row group, with test count (`running N tests`) to prove no 0-test false green.
- Test names with advisory-id prefixes written `<pfx>_...`.
- Tables: `| # | Scratch edit (symbol) | Red tests | Restore |`; rows N, Na/Nb for split controls; residuals labelled "RESIDUAL, accepted by operator <date>".
- `## Suite gaps found and closed (blocker rule)`: a row that turns NOTHING red is a gap, closed by a test committed alone before redoing the row (see P5/P8).
- `## End state`: empty `git status --porcelain crates/`, full-suite pass counts, no revert commits.
- D-23/D-26 exceptions (#1497, #1913 characterization tests) listed explicitly as green-pre-change.

## Shared Patterns

### Test conventions
**Source:** `filter.rs:153-157`, `capability.rs:2896+`. Test modules use `#[cfg(test)] #[allow(clippy::unwrap_used)] mod tests { use super::*; }`; production code has no `.unwrap()`/`.expect()` (clippy `-D clippy::unwrap_used`). Selectors (verified in RESEARCH): `cargo test -p nono-sandbox --lib net_filter`, `-p nono-sandbox-proxy --lib filter::`/`config::`/`oauth2::`, `-p nono-sandbox-cli --bin nono network_policy::`/`proxy_runtime::`/`proxy_command::`, `-p nono-sandbox-cli --bin nono-wfp-service port_range`. Require "exits 0 AND runs >= 1 test".

### DNS-rebinding guard
**Source:** `filter.rs:13-23, 108-118`. `CheckResult.resolved_addrs` returned only on allow; callers connect to those addresses. Preserve through all refactors.

### Source-scan guard
**Source:** `crates/nono-proxy/tests/spiffe_integration.rs:246-291`. Do not rename `check_host` or reorder its call before credential mint.

### Cross-target clippy
Every plan touching: `capability.rs`, `proxy_runtime.rs`, `sandbox_prepare.rs`, `profile_runtime.rs`, `profile/mod.rs`, `query_ext.rs`, `command_runtime.rs`, `launch_runtime.rs`, `cli.rs`, `package_cmd.rs`, `nono-wfp-service.rs`, `proxy server.rs`; plus both dependency plans (NETH-06, NETH-07). Runbook: `.planning/templates/cross-target-verify-checklist.md`. `net_filter.rs`, `filter.rs`, `config.rs`, `oauth2.rs`, `trust/*.rs`, `network_policy.rs`, `proxy_command.rs` have no cfg-gated Unix blocks.

### Commit / process
DCO `Signed-off-by: Oscar Mack Jr <oscar.mack.jr@gmail.com>`; lowercase Conventional Commit subjects (feat/fix); `cargo fmt --all -- --check` in the gate; `.planning/` text states fork behaviour only; never run `gsd-sdk` STATE/ROADMAP writers; perturbation runs sequential, no `crates/` edits during one.

## No Analog Found

| File | Role | Data Flow | Reason |
|---|---|---|---|
| per-route token-bucket limiter (`rate_limit.rs`) | middleware | request-response | No rate limiter in repo; use RESEARCH #1428 row (bounded delay then 429) and `credential.rs` for load-error/no-leak style only |
| Committed sigstore golden bundle fixtures + `.SOURCE` note | test fixture | file-I/O | No bundle fixture or `.SOURCE` convention exists; only `trust-root-frozen.json` (a trust root, not a bundle). Mint on the 0.8 stack BEFORE any sigstore edit (D-27) |
| Pure (non-cfg) WFP range-check fn for Linux/macOS coverage | utility | transform | WFP module is Windows-only; optional |

## Metadata

**Analog search scope:** `crates/nono/src` (net_filter, capability, trust), `crates/nono-proxy/src` (filter, config, config/endpoint_regression, credential, oauth2, reverse), `crates/nono-cli/src` (profile_runtime, proxy_command, proxy_runtime, network_policy, bin/nono-wfp-service), `.planning/phases/121-*`.
**Files scanned:** ~20 read (targeted ranges), plus greps across `crates/`.
**Pattern extraction date:** 2026-10-16
