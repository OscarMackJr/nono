---
phase: 122-network-filter-credential-route-hardening
reviewed: 2026-10-17T00:00:00Z
depth: standard
diff_base: 387abf07
files_reviewed: 38
files_reviewed_list:
  - crates/nono/src/net_filter.rs
  - crates/nono/src/capability.rs
  - crates/nono/src/machine_policy.rs
  - crates/nono/src/trust/bundle.rs
  - crates/nono/src/trust/signing.rs
  - crates/nono/tests/sigstore_golden.rs
  - crates/nono/Cargo.toml
  - crates/nono-proxy/src/filter.rs
  - crates/nono-proxy/src/config.rs
  - crates/nono-proxy/src/config/host_regression.rs
  - crates/nono-proxy/src/external.rs
  - crates/nono-proxy/src/oauth2.rs
  - crates/nono-proxy/src/rate_limit.rs
  - crates/nono-proxy/src/reverse.rs
  - crates/nono-proxy/src/server.rs
  - crates/nono-proxy/src/lib.rs
  - crates/nono-cli/src/bin/nono-wfp-service.rs
  - crates/nono-cli/src/capability_ext.rs
  - crates/nono-cli/src/launch_runtime.rs
  - crates/nono-cli/src/network_policy.rs
  - crates/nono-cli/src/package_cmd.rs
  - crates/nono-cli/src/profile/mod.rs
  - crates/nono-cli/src/profile_runtime.rs
  - crates/nono-cli/src/proxy_command.rs
  - crates/nono-cli/src/proxy_runtime.rs
  - crates/nono-cli/src/query_ext.rs
  - crates/nono-cli/src/sandbox_prepare.rs
  - crates/nono-cli/src/trust_cmd.rs
  - crates/nono-cli/src/trust_intercept.rs
  - crates/nono-cli/src/trust_refresh.rs
  - crates/nono-cli/src/trust_scan.rs
  - crates/nono-cli/src/why_runtime.rs
  - crates/nono-cli/data/nono-profile.schema.json
  - crates/nono-cli/Cargo.toml
  - tools/sign-fixture/src/main.rs
  - scripts/regenerate-tuf-test-fixtures.sh
  - ../nono-py/src/override.rs
  - ../nono-py/Cargo.toml
findings:
  critical: 1
  warning: 5
  info: 7
  total: 13
status: issues_found
---

# Phase 122: Code Review Report

**Reviewed:** 2026-10-17
**Depth:** standard (diff-focused, `387abf07..HEAD`; nono-py `55c9509..HEAD`)
**Files Reviewed:** 38
**Status:** issues_found

## Summary

The phase adds a shared host normalizer and moves the name decision ahead of DNS. It also adds port-scoped denies, fatal grammar for allow and deny entries, per-route rate limiting, the #1392 hard error, the `verify_profile_packs` gate on `nono proxy`, range validation in both the capability layer and the WFP emitter, and the sigstore 0.8 to 0.15 bump.

Several things check out:

- **Pre-DNS ordering.** `check_host_with_resolver` runs `name_gate` before it calls the resolver.
- **Rebinding guard.** It is kept: `resolved_addrs` is returned only on allow, and the raw-host fallback in `connect_upstream_tls` is gone.
- **D-09 and D-24.** Both are implemented on the correct paths.
- **sigstore migration.** I compared `VerificationPolicy::any_identity()` in 0.15 against `VerificationPolicy::default()` in 0.8 and found no loosening:
  - `verify_tlog`, the certificate chain and the SCT check are all still on.
  - No `skip_*` call appears anywhere in production code.
  - `require_issuer` keeps the exact-issuer pin.
  - `verify_prehashed` in 0.15 checks the digest length.
- **No new panics.** No `.unwrap()` or `.expect()` was added to non-test code.

The main defect is a deny-list bypass. Variants of an IP literal are not fully normalized: an IPv4-mapped IPv6 spelling of an IP in the deny list gets past it. That breaks the D-08 rule that every variant of a denied host is denied. The rest are fail-open-adjacent API gaps (port-scoped denies that are silently skipped, and a diagnostic that cannot see denies), an allowlist widening that conflicts with D-12, and several user-facing error strings broken by a lost line continuation.

## Narrative Findings (AI reviewer)

## Critical Issues

### CR-01: IPv4-mapped IPv6 literal bypasses user IP deny entries (deny list and port-scoped deny)

**File:** `crates/nono/src/net_filter.rs:208`, `:228`, `:242`, `:607-628`
**Issue:** `normalize_host` returns `NormalizedHost::Ip(IpAddr::V6(v6))` for a bracketed IPv6 literal without collapsing an IPv4-mapped address to IPv4. `canonical()` then yields `"::ffff:10.0.0.5"`, while a deny entry `10.0.0.5` (or `10.0.0.5:22`) is stored as `Exact("10.0.0.5")`. `check_name` compares the two as strings (`self.deny_hosts.contains(&canonical)` and `*h == canonical` for port denies), so the comparison misses.

Only `is_metadata_host` and `is_metadata_ip` use `canonical_ip`. The user deny list does not.

Trace in allow-all mode, or with a bare `*` allow, with `deny_domain: ["10.0.0.5"]`, for `CONNECT [::ffff:10.0.0.5]:443`:
1. `name_gate` finds no deny match.
2. The canonical name parses as an `IpAddr`, so it is "resolved" to itself.
3. `check_resolved` does not flag it: it is not link-local and not a metadata address.
4. The verdict is **Allow**, and the proxy dials `[::ffff:10.0.0.5]:443`. That reaches 10.0.0.5 on Linux and macOS, where dual-stack sockets are the default.

The same bypass works in reverse (deny `[::ffff:a.b.c.d]`, request `a.b.c.d`) and against `host:port` denies. D-08 requires every variant of a denied host to be denied; numeric IPv4 spellings are covered, but this IPv6 spelling is not.
**Fix:** Canonicalize mapped addresses inside the normalizer, so deny entries, allow entries, the metadata check and the resolver all see one form:
```rust
// normalize_host, both IPv6 arms:
.map(|v6| NormalizedHost::Ip(canonical_ip(&IpAddr::V6(v6))))
// and in the url::Host::Ipv6 arm:
Ok(url::Host::Ipv6(v6)) => Ok(NormalizedHost::Ip(canonical_ip(&IpAddr::V6(v6)))),
```
Then add `"[::ffff:10.0.0.5]"` and `"[::ffff:10.0.0.5]:22"` request variants against a `10.0.0.5` / `10.0.0.5:22` deny to the `check_name_denies_every_explicit_deny_variant_in_both_modes` corpus and the recording-resolver test. Prove the change with a perturbation run.

## Warnings

### WR-01: Endpoint-route upstream port is stripped into a bare-host allow entry, widening the allowlist to every port

**File:** `crates/nono-cli/src/proxy_runtime.rs:444-466`
**Issue:** For an endpoint-scoped allow such as `--allow-domain https://localhost:8443/v1/**`, the new code parses the upstream URL and pushes `host_str()` (`localhost`) into `plain_hosts`. The test `endpoint_route_upstream_port_is_stripped_from_allowed_hosts` locks this in.

Before this change, the pushed `localhost:8443` was an exact entry that never matched, so it was inert. Now the plain allowlist admits CONNECT to `localhost` (or any endpoint-route host) on **every** port, outside the L7 endpoint rules. A port-qualified allow intent is turned into a bare-host allow with no error. D-12 forbids exactly that ("must not be silently treated as the bare host"). It also opens proxy-side SSRF to host-local services on other ports.
**Fix:** Do not add explicit-port endpoint upstreams to the plain allowlist. Either keep endpoint-route upstream reachability inside the route machinery, which already resolves the upstream via the route, or reject a non-default port on an endpoint-scoped allow until port-scoped allows exist (deferred under D-12). At minimum, push the host only when `parsed.port().is_none()`, and fail with a named error otherwise.

### WR-02: Public `HostFilter::check_host` / `ProxyFilter::check_host_with_ips` silently ignore port-scoped deny entries

**File:** `crates/nono/src/net_filter.rs:556-571`, `crates/nono-proxy/src/filter.rs:185-187`
**Issue:** `check_host` calls `self.check_name(host, None)`. With `None`, the `deny_host_ports` and `deny_suffix_ports` lists are never evaluated, so a filter built with `evil.com:443` returns `Allow` for `evil.com`. These are public library APIs. Any embedder, test, or future call site that uses the documented "composition" entry point gets a fail-open on port-scoped denies with no signal. Today the production proxy paths use `check_host(host, port)` / `check_name_only(host, port)`, so this is latent, not live.
**Fix:** Make the port mandatory on the public composed API, for example `check_host(&self, host: &str, port: u16, resolved_ips: &[IpAddr])`. If a port-less form must stay, treat any port-scoped deny that matches the host as a deny when the port is unknown (fail secure), rather than skipping it.

### WR-03: `nono why --host` never applies the deny list; the new "port-aware" comment is false

**File:** `crates/nono-cli/src/query_ext.rs:266-293`
**Issue:** `query_network` builds the filter from `allowed_domains` only and never calls `try_with_denied_hosts`. The new code calls `check_name(&domain, Some(port))` with the comment "so port-scoped denies are honoured whenever a deny list is present on the filter", but this filter never has one. `nono why` therefore reports **Allow** for a host in `deny_domain`, whether the deny is bare or `host:port`, while the proxy would deny it. A diagnostic that contradicts enforcement on the deny side misleads operators about what is blocked.
**Fix:** Thread the expanded deny list into `query_network` (`expand_proxy_deny` output) and build `HostFilter::try_new(..)?.try_with_denied_hosts(&denied)?`. Report an invalid deny list the same fail-secure way as `invalid_allowlist`. Fix or remove the comment.

### WR-04: Lost `\` line continuations embed 18-space runs in user-facing error messages

**File:** `crates/nono-cli/src/proxy_runtime.rs:218`, `crates/nono-proxy/src/config.rs:192`, `:197`, `crates/nono-cli/src/profile/mod.rs:1811`, `crates/nono-cli/src/bin/nono-wfp-service.rs:1249`, `crates/nono/src/trust/bundle.rs:1191` (test message)
**Issue:** These string literals were joined onto one line without the trailing `\`, so the source contains runs of spaces inside the literal. One example: `"... blocking all                  network access makes ..."`. This is the D-16 #1392 hard-error text that is promised in the v0.81.0 release notes. The rate-limit load errors, the upstream_bypass error and the WFP refusal are affected the same way. The messages still render, but they are malformed. Any test that matches a phrase spanning a break, or a release-note quote, will not match.
**Fix:** Restore the continuations:
```rust
"{block_source} cannot be combined with {upstream_source}: blocking all \
 network access makes the upstream proxy unreachable. Remove \
 {block_source} to use the upstream proxy, or remove {upstream_source} \
 to keep the network blocked."
```
Apply the same fix at each listed site. Add an assertion that the D-16 message has no `"  "` double-space.

### WR-05: Duplicate normalized `route_rate_limits` keys collapse silently, and the looser limit can win

**File:** `crates/nono-proxy/src/rate_limit.rs:90-106`, `crates/nono-proxy/src/config.rs:177-201`
**Issue:** Both the validator and `RouteRateLimiter::new` key on `trim_matches('/')`, but neither rejects two raw keys that normalize to the same route. For a config with `{"/svc/": {rpm: 1}, "svc": {rpm: 6000}}`, both entries validate. `BTreeMap` iteration order (`"/svc/"` before `"svc"`) means `buckets.insert` keeps the last one, here the **6000 rpm** entry. A security-relevant limit is resolved by an accident of sort order rather than refused. The CLI keys by credential name, so it cannot produce this, but `ProxyConfig` is a public serde surface.
**Fix:** In `validate_route_rate_limits`, collect the normalized labels into a `HashSet`, and on a duplicate return `route_config_error("route '{label}': route_rate_limits declares the route more than once; refusing to start")`.

## Info

### IN-01: `is_proxy_denied_metadata_ip` duplicates the core metadata check without `canonical_ip`

**File:** `crates/nono-proxy/src/config.rs:554-559`
**Issue:** D-07 asks for one source of truth. This helper re-implements `net_filter::is_metadata_ip` with plain `==`, so `[::ffff:169.254.169.254]` is not matched here. Today it is still caught by `is_link_local_ip`, but the two checks have already drifted.
**Fix:** Export a `pub fn is_cloud_metadata_ip(&IpAddr) -> bool` from `net_filter` and call it here.

### IN-02: Chunked token decode leaves token plaintext in non-zeroized buffers

**File:** `crates/nono-proxy/src/oauth2.rs:312-326`
**Issue:** The `decoded` `Vec<u8>` from `decode_chunked_body` holds the access token. On the `String::from_utf8` error path it is dropped without being zeroized, and any intermediate buffers inside `decode_chunked_body` are not zeroized either. The success path moves the buffer into `Zeroizing`.
**Fix:** Wrap the result: `let decoded = Zeroizing::new(decode_chunked_body(..)?);`. Convert with `std::str::from_utf8(&decoded)` plus a copy into `Zeroizing<String>`.

### IN-03: The keyed golden negative control does not exercise verification for the artifact flip

**File:** `crates/nono/tests/sigstore_golden.rs:117-121`
**Issue:** The "flipped artifact" case only asserts `bundle_digest != bytes_digest(&bad_artifact)`, which is true by construction. No production verifier is called on the tampered artifact.
**Fix:** Run the real artifact-binding check that production uses for keyed packs, so the assertion fails if that check is ever removed.

### IN-04: The rate-limit audit uses the `EndpointPolicy` denial category

**File:** `crates/nono-proxy/src/reverse.rs:1770`
**Issue:** In the audit trail, a 429 from rate limiting looks the same as an endpoint-policy denial. Only the free-text reason tells them apart.
**Fix:** Add a dedicated `RateLimited` category, or document the reuse.

### IN-05: Stale comment above the rate-limit gate

**File:** `crates/nono-proxy/src/reverse.rs:387`
**Issue:** `// DNS resolve + host check via the filter` now sits above `enforce_route_rate_limit`, not above `check_host`.
**Fix:** Move the comment down to the `check_host` call.

### IN-06: `BypassMatcher` does not use the shared normalizer

**File:** `crates/nono-proxy/src/external.rs:40-72`
**Issue:** Bypass matching lowercases the raw host only. Trailing-dot and IDN variants miss the bypass and go to the enterprise proxy instead. This is functional only, because the name gate still applies. Profile load validates `upstream_bypass` with the core grammar; the `--upstream-bypass` CLI flag is not validated.
**Fix:** Normalize both the patterns and the request host with `normalize_host`, and validate the CLI flag the same way as the profile key.

### IN-07: `why_runtime` silently falls back to the raw list when the embedded policy fails to load

**File:** `crates/nono-cli/src/why_runtime.rs:17-26`
**Issue:** The function now returns `Result`, but the `load_network_policy` failure branch still returns `Ok(raw list)` instead of propagating the error. That goes against "security-list load failures are fatal".
**Fix:** Change the branch to `let net_policy = network_policy::load_network_policy(policy_json)?;`.

---

_Reviewed: 2026-10-17_
_Reviewer: Claude (gsd-code-reviewer)_
_Depth: standard_
