# v0.81.0 release notes input (Phase 122)

Collected from the 122-02 .. 122-10 SUMMARY files. Fork behaviour only.

## Breaking changes

1. **`--block-net` / profile `network.block` combined with an upstream proxy is a hard error.** Applies to `--block-net` with `--upstream-proxy`, and to profile `network.block` with either a profile `upstream_proxy` or the flag. Previously the first was silently BlockAll and the second a strict filter. Fix: drop `block-net`/`network.block`, or drop the upstream proxy. (Applies on the `nono run` / shell path; `nono proxy` has no `--block-net`.)
2. **A `host:port` entry in an allow list is a fatal load error** (`--allow-domain`, profile `network.allow_domain`, network-policy groups, manifests, `nono proxy`). Use the bare host; port-scoped allow is not supported. This replaces the earlier warn-and-ignore-the-port behaviour.
3. **Malformed allow, deny and `no_proxy` entries are fatal at load**, and the error names the entry. This includes `*evil.com` (star without the dot), empty labels, bad IDNA, control characters, unbracketed IPv6 and a bare `*` in a deny list. A bare multi-label `no_proxy` entry now fails at profile load (use `.example.com` or `*.example.com`) instead of at proxy start. `nono profile validate` fails too.
4. **An allowed name that fails to resolve, or resolves to no addresses, is denied** with an explicit resolution-failure reason on direct paths. The enterprise upstream-proxy path stays name-only (no lookup).
5. **Credential `url_path` inject mode refuses a credential containing `/`** (Phase 121 CR-01). The error names the route and the class, never the credential. Use a base64url-encoded credential or `inject_mode: header`.
6. **Inverted or zero-end localhost port ranges are rejected at build time on every platform**, and the Windows WFP policy emitter independently refuses ill-formed ranges (the install fails and nothing is installed). `start == end` stays valid.
7. **Bad per-route rate limit configuration fails proxy start** (zero or over-cap values, or a key naming no configured route).

## Behaviour changes

- `host:port` deny entries are enforced per port (`evil.com:443`, `*.evil.com:8443`, `[::1]:8080`); a bare deny blocks every port; any matching deny wins over any allow, including wildcard and allow-all.
- Hostnames are normalized (UTS-46/IDNA, trailing dot, case, control characters, numeric IPv4 forms) before matching and before any DNS lookup; only the canonical name is resolved. Hosts that cannot be normalized are denied. Cloud-metadata names and numeric/IPv6 forms of the metadata addresses deny.
- Per-route rate limits for the reverse proxy: profile `network.custom_credentials.<name>.rate_limit { requests_per_minute (1..=6000), burst (1..=600, optional, default min(rpm, 600)) }`. A request is delayed up to 2 s when a token is near, otherwise answered 429 with `Retry-After` and an audit entry naming the route id only. Bounds are checked at profile load (`nono profile validate`); misspelled keys beside `rate_limit` are load errors; overrides inherit the base limit when silent. Built-in network-policy credentials do not support a rate limit. Unauthenticated requests never consume a route's budget.
- OAuth2 token endpoints that answer with `Transfer-Encoding: chunked` now work for both client-credentials and jwt-bearer exchanges. Malformed, truncated or oversize chunked responses fail without echoing the body.
- `nono run --no-audit` now turns the proxy network audit buffer off (no more "audit buffer full" warnings). The standalone `nono proxy` audit drain is unchanged.
- `nono proxy --profile` verifies pack trust before it reads credential routes.
- `ProxyConfig` gains `enable_network_audit` (serde default true) and `route_rate_limits` (serde default empty). Binding code that builds `ProxyConfig` with an exhaustive literal needs the new fields (nono-py was updated; nono-ts and the C bindings have no such literal).
- Credential-only configs (no allow list) remain allow-all. This is characterized by tests; there is no change, and credential upstreams are deliberately not auto-added to an allow list.
- `nono why` reports an invalid allow list as denied (`invalid_allowlist`) and never falls back to allow-all.
- Dependency refresh for the audit gate (rustls, quinn-proto, h2, anyhow, event-listener); no audit ignore was added.

## Known, out of scope

- Five unmaintained-crate warnings remain by decision: async-std, fxhash, paste, rustls-pemfile, unsafe-libyaml (D-25). No vulnerabilities.
- A child-side DNS channel is not addressed (deferred).
- Smart-NO_PROXY `host:port` parsing for allowed hosts in `crates/nono-proxy/src/server.rs` is now effectively dead code; cleanup is a follow-up.
- Windows: the capability state file is readable by the Low-IL arm but an AppContainer child would need a package-SID read ACE (`nono why --self` availability only); routed to the Windows verification SPEC.

## sigstore

- The Sigstore verification and signing stack moved from 0.8 to 0.15.0. Signatures and bundles produced earlier still verify; verification strength is unchanged (certificate chain, SCT and transparency log checks stay on).
- Keyless signing (`nono trust sign --keyless`) now fetches the Sigstore signing configuration over the network at signing time.
- Third-party bundles whose DSSE envelope carries more than one signature are no longer accepted by the parser.
- The embedded public-good trust root is now v15 (valid until 2026-11-20); refresh it before then.
- Windows: building the core library crate on its own requires NASM on PATH; workspace and CLI builds are unaffected.
