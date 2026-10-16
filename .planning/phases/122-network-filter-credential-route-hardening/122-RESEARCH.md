# Phase 122: Network Filter + Credential-Route Hardening - Research

**Researched:** 2026-10-15
**Domain:** Rust proxy/egress filtering (nono-proxy + core `net_filter`), Windows WFP range emitter, cargo dependency refresh, sigstore-rust API migration
**Confidence:** HIGH on code reads and measured results (all file:line evidence taken this session); MEDIUM on the sigstore 0.15 runtime-behaviour delta (changelog-cited, only parse-level wire compatibility measured)

<user_constraints>
## User Constraints (from CONTEXT.md)

### Locked Decisions

#### Carried forward (already decided; do not re-ask)
- **D-01:** `idna` is APPROVED as a direct dependency for #1676. It is already in Cargo.lock at 1.1.0 via `url`. If any dependency or bump cannot be resolved, STOP and verify the package name; do not substitute a different crate. (Source: UPST13 review, Section 7 resolution 6.)
- **D-02:** The sigstore bump is its own plan. The fork is at sigstore **0.8.0** (`sigstore-verify`, `sigstore-sign`) with `sigstore-trust-root` pinned at `=0.9.0`. Before changing code, read the API diff against `crates/nono/src/trust/`. Rebuild `../nono-py` with `maturin build` and run its tests (the v3.2 signed-override path).
- **D-03:** #1428, #1392 and #1497 enter this phase as ABSORB, carried from the Phase 121 disposition table (`121-UPST13-DISPOSITION.md`).
- **D-04:** Process rules from Phase 121 apply unchanged:
  - Every new test is RED on the pre-change fork, and gets a perturbation proof.
  - Perturbation runs are sequential. Nothing edits `crates/` while one is running, because the restore uses `git checkout -- crates/`.
  - Any change to cfg-gated Unix code needs cross-target clippy on both targets: `cross` for linux-gnu, and `cargo-zigbuild` for darwin with `SDKROOT` unset.
  - Test selectors must run at least one test. The real package names are `nono-sandbox-proxy`, `nono-sandbox-cli` (use `--bin nono`) and `nono-sandbox`.
  - `.planning/` text describes only the fork's behaviour. No advisory identifiers beyond those already in the requirements, and no claims about whether upstream is affected.
  - Never run the `gsd-sdk` STATE/ROADMAP writers.

#### Name normalization and pre-DNS ordering (NETH-01, NETH-02)
- **D-05:** **Un-normalizable request host → deny.** This covers invalid IDNA or punycode, control characters, and an empty label. Such a host is never matched and never resolved. The audit reason names the class only.
- **D-06:** **Malformed allow/deny entry → fatal load error.** This applies in config, profiles and CLI flags. The error names the entry, and nono refuses to start. This applies CLAUDE.md's rule that security-list load failures are fatal.
- **D-07:** **One normalizer, in core `crates/nono` (`net_filter`).** It is a primitive, not policy, so it fits the library boundary. The same function must be used by:
  - the proxy filter (`crates/nono-proxy/src/filter.rs`);
  - the core `HostFilter` (`crates/nono/src/net_filter.rs`);
  - no_proxy validation (`crates/nono-proxy/src/config.rs` `validate_no_proxy_entry` / `validate_no_proxy_host_pattern`).

  All three must agree on what a name is. This extends the 109 D-06 rule, that validation and enforcement agree on "always denied". The cloud-metadata hostname list is matched after normalization.
- **D-08:** **Variants are normalized, then matched; they are not rejected.** Trailing-dot FQDNs, mixed case and punycode/IDN forms map to one canonical name, and then the normal allow/deny decision runs. Success criterion: each variant of a denied host, and of every metadata hostname, is denied.
- **D-09:** **An allowed name that fails to resolve, or resolves to zero addresses, is denied.** The audit reason is an explicit resolution failure. Today the name-only verdict stands with an empty address list; that changes.
- **D-10:** **The deny list and metadata check run before DNS in every mode, including allow-all** (no allowlist configured). The recording-resolver test covers both modes. The post-resolution checks still run after DNS for allowed names: the link-local IP check (`net_filter.rs` around `:247`) and the metadata-IP check.

#### host:port deny syntax (NETH-03)
- **D-11:** Supported deny forms: exact `host:port`, `*.domain:port`, and bracketed IPv6 `[v6]:port`. Port ranges are NOT allowed in hostname entries; ranges stay in the localhost-port capability.
- **D-12:** `host:port` is accepted in **deny lists only** this phase. A `host:port` entry in an allow list is a **fatal load error**; it must not be silently treated as the bare host. Port-scoped allows are deferred.
- **D-13:** Precedence: **any matching deny wins.** A bare-host deny blocks every port. A `host:port` deny blocks that port only. Deny always beats allow, including a wildcard allow. There is no "most specific wins" rule.

#### NETH-05 absorb set
- **D-14:** **#1428 per-route rate limiting: ABSORB, adapted to fork style.**
  - A bad limit config is a load error.
  - Audit and deny reasons never include a credential or phantom value. The 121 no-leak tests and needles extend to it.
- **D-15:** **#1789 declarative credentials from profiles: ABSORB, but only from verified sources.**
  - Accepted sources: built-in profiles, user profiles, and packs that passed pack trust (Phase 121 `verify_pack_trust`).
  - Profile-declared routes go through exactly the same load-time validation as CLI routes, including the CR-01 url_path credential rules (no `/`, no path-shaping) and WR-01 template rules.
  - A pack that has not been verified cannot contribute a credential route.
- **D-16:** **#1392 (upstream proxy + block-net) and #1497 (a credential alone must not enable the host filter): hard error immediately.**
  - The error names the conflicting flags and the fix.
  - Both go in the v0.81.0 release notes.
  - There is no warn-first period.
- **D-17:** **#1606 (the process reading its own capability-state file): the researcher decides from a code read.**
  - Absorb it only if the same defect exists on the Windows path.
  - Otherwise record SKIP, with the evidence.
- **D-18:** The remaining small PRs default to **ABSORB after a confirming read**: #1913 (keep the query string on jwt-bearer `token_url`), #1976 (decode chunked client-credentials token responses), #1682/#1766 (network audit buffer for `--no-audit` and standalone proxy) and #1686 (`--extends` on `nono proxy`). Disposition can change on evidence, and each change is recorded in a per-PR table.

#### Port ranges (NETH-04)
- **D-19:** Build-time validation rejects `end == 0` and `end < start`, alongside the existing `start == 0`, at both sites in `crates/nono/src/capability.rs` (around `:1165` and `:1349`), on every platform.
  - The WFP emitter in `crates/nono-cli/src/bin/nono-wfp-service.rs` (`FWP_RANGE0` construction, around `:1527`-`:1585`) independently refuses an ill-formed range. This is defence in depth, for input that bypassed capability validation, such as IPC from an older client.
  - Its refusal fails the install rather than skipping the filter.
  - `start == end` (a single port) stays valid.

#### Dependencies (NETH-06, NETH-07)
- **D-20:** **sigstore acceptance bar.** All of the following must hold; if any fails, fall back to the newest version that passes all of them:
  - (a) A committed golden bundle produced by the current 0.8 stack still verifies under the new version. This covers installed packs, signed overrides and attestations.
  - (b) Sign→verify round-trips under the new version.
  - (c) `../nono-py` rebuilds with `maturin build` and its tests pass.

  Record the chosen version and the reason.
- **D-21:** **`cargo audit` ignores require operator sign-off.** If an advisory has no fixed version, the plan stops and asks. It does not add an ignore entry itself. Each approved ignore is documented with the advisory id, why it is unreachable or unfixable, and a revisit trigger. NETH-06 names these targets: RUSTSEC-2026-0221 (event-listener), aws-lc-rs, rustls, h2 and quinn-proto.
- **D-22:** **Ordering.**
  - Plain advisory bumps (`cargo update` and targeted bumps) land first, so the rest of the phase is tested on current dependencies.
  - The sigstore bump is the **last plan and runs alone**, so a fallback or revert doesn't tangle with the filter work.

### Claude's Discretion
- The shape of the test seam for the recording resolver: trait injection, a resolver closure, or a cfg(test) hook. It must prove that `lookup_host` is not called for a denied or disallowed name.
- Error and audit message wording, within D-05/D-06/D-16 (name the class or entry, never a secret).
- Plan split and wave layout, subject to D-22 and the "same files" serialization with the proxy work.

### Deferred Ideas (OUT OF SCOPE)
- **Child-side DNS as an exfiltration channel.** A confined child triggering name resolution itself, through the system DNS Client service. Raised in quick `261015-v4e`, takeaway 7 (follow-up F7). It belongs in the Windows verification SPEC (a WS3 case or WS5) and the fail-direction contract, not here. NETH-01 covers only the proxy's own lookups.
- **Port-scoped allow entries** (`host:port` in allow lists): a new capability (D-12).
- **Port ranges in hostname deny entries** (D-11).
- Reviewed todos not folded: `20260611-msi-vcredist-prereq.md` and `20260611-poc-cert-broker-clean-host.md` (v3.5 host-gated distribution todos, unrelated).
</user_constraints>

<phase_requirements>
## Phase Requirements

| ID | Description | Research Support |
|----|-------------|------------------|
| NETH-01 | Allow/deny decisions made before any DNS; a disallowed name never reaches `lookup_host` (recording resolver proof) | Today `ProxyFilter::check_host` resolves first (`filter.rs:92-106`). Closure-injected resolver seam + split "name verdict" / "resolved verdict" in core (Architecture Patterns 1-2). 5 call sites of `check_host` enumerated. |
| NETH-02 | Hostnames normalized (trailing dot, punycode via `idna`, control chars) before matching, incl. metadata hostnames | Measured idna 1.1.0 behaviour table (Code Examples); normalizer recipe; two divergent metadata lists to unify (`net_filter.rs:98`, `config.rs:482`). |
| NETH-03 | `host:port` deny enforced and wins under wildcard allow | Fork's `check_host` has no port (`net_filter.rs:224`); `expand_proxy_deny` strips ports (`network_policy.rs:401-407`); fork currently WARNS and strips ports on allow (`network_policy.rs:498-513`) so D-12 is a behaviour break; internal `plain_hosts` pushes can contain `:port` (`proxy_runtime.rs:389-396`). |
| NETH-04 | Inverted/zero-end port range rejected at build time everywhere; WFP emitter fails secure | Two sites `capability.rs:1164`, `:1348`; emitter `nono-wfp-service.rs:1575-1608`; profile and manifest paths already reject `start > end` (`profile_runtime.rs:887-892`, `manifest_convert.rs:95`), so the gap is library/FFI/Python callers and IPC. |
| NETH-05 | Proxy hardening set with per-PR disposition | Per-PR table below; **three dispositions differ from the CONTEXT defaults on evidence** (#1497, #1789, #1686/#1766) and one needs an operator call (D-16 for #1497). |
| NETH-06 | `cargo audit` clean | Measured: 9 vulnerabilities (5 quinn-proto, 4 rustls) + warnings; all fixed by semver-compatible `cargo update`; no ignore needed. |
| NETH-07 | sigstore 0.8 to 0.14/newest; attestation tests + nono-py green | Newest is **0.15.0** (2026-10-13); MSRV 1.86 < workspace 1.95. Trial compile measured: 8 edit sites in `nono`, 9 in `nono-cli`, 3 in `sign-fixture`, plus nono-py. No committed golden bundle exists (Wave 0 gap). |
</phase_requirements>

## Summary

The phase is mostly well-understood plumbing, but research found **six facts that change how the CONTEXT decisions must be executed**: (1) the fork presently *accepts and warns about* `host:port` allow entries and strips the port (`network_policy.rs:498-513`), so D-12's fatal error is a user-visible break, and the CLI itself generates `host:port` strings internally (`proxy_runtime.rs:389-396`) that would trip it; (2) `ProxyFilter::check_host` is also the call used by the external-proxy path (`external.rs:130`), where the local machine may legitimately be unable to resolve names, so D-09 (deny on resolution failure) needs a scoped answer; (3) #1497's defect does not exist in this fork because credential route upstreams are never added to the allowlist at all, so D-16's "hard error" for #1497 has no flag combination to reject; (4) #1789's upstream data model (`credential_providers`/`credential_routes`) was deliberately not ported, but a *real* trust gap exists: `nono proxy --profile <pack>` loads pack profiles without calling pack-trust verification; (5) sigstore 0.15.0 is the newest and is reachable, but it removes `VerificationPolicy::default()`, `verify_with_key`, and the `DEFAULT_TUF_URL`/`PRODUCTION_TUF_ROOT` constants and makes bundle structs `#[non_exhaustive]`; the fork has **no committed golden sigstore bundle** so D-20(a) needs a Wave 0 fixture minted on the 0.8 stack before the bump; (6) `cargo audit` is fixed entirely by semver-compatible updates (verified by dry-run and in a scratch copy), and the two existing audit-ignore entries become unnecessary.

The core design is: one normalizer in `crates/nono/src/net_filter.rs` built on `idna::uts46::Uts46::to_ascii` with `AsciiDenyList::URL` plus explicit control-character rejection (the plain `domain_to_ascii` accepts NUL, measured), a split of `HostFilter` into a pre-DNS *name verdict* and a post-DNS *resolved verdict*, and a closure-injected resolver in `ProxyFilter` so the recording-resolver tests need no trait objects and no `cfg(test)` hooks. The normalized name, not the raw string, must be what is resolved and what is matched (invisible code points such as U+00AD and U+200B are silently deleted by UTS 46, measured).

**Primary recommendation:** Wave order = deps refresh (NETH-06) first; then port-range (NETH-04, disjoint files) in parallel with normalizer + pre-DNS (NETH-01/02); then `host:port` + fatal load errors (NETH-03); then the CLI/proxy hardening set; rate limiting last of the filter work; sigstore (NETH-07) last and alone. Surface the four operator questions in Open Questions before planning.

## Architectural Responsibility Map

| Capability | Primary Tier | Secondary Tier | Rationale |
|------------|-------------|----------------|-----------|
| Hostname normalization (idna, trailing dot, control chars) | Core library (`nono::net_filter`) | — | Pure primitive, no policy (D-07, library boundary table in CLAUDE.md). |
| Allow/deny/metadata decision (name-only, pre-DNS) | Core library (`HostFilter`) | nono-proxy `ProxyFilter` | The *decision data* is the caller's; the algorithm is a primitive. |
| DNS resolution + post-resolution IP checks | nono-proxy (`ProxyFilter`) | — | Network I/O; owns the `CheckResult` rebinding guard. |
| Fatal load of allow/deny/no_proxy entries | CLI (flags, profiles, policy) | nono-proxy `server::start` (last choke point) | Early user-facing error in CLI; `start()` as defence in depth because bindings and the agent daemon call it directly. |
| `host:port` deny syntax | Core library (parse) | CLI (`expand_proxy_deny` stops stripping) | Entry grammar is a primitive; which flag it came from is CLI. |
| Port-range validation | Core library (`CapabilitySet`) | WFP service (defence in depth) | Build-time validation on every platform; emitter must not trust IPC. |
| Upstream-proxy + block-net error, credential/filter interplay | CLI (`proxy_runtime`, `sandbox_prepare`) | — | Flag-combination policy lives in the CLI. |
| Per-route rate limiting, chunked token decode, audit buffer toggle | nono-proxy | CLI (profile plumbing) | Request-path behaviour. |
| Pack trust before credential routes | CLI (`profile_runtime`, `proxy_command`) | — | Existing `verify_profile_packs` gate must also front `nono proxy --profile`. |
| sigstore bundle/sign/verify | Core library (`trust/`) | CLI (`trust_cmd`, `trust_refresh`), `tools/sign-fixture`, `../nono-py` | API surface is in core; CLI and two other crates consume it. |

## Standard Stack

### Core
| Library | Version | Purpose | Why Standard |
|---------|---------|---------|--------------|
| `idna` | 1.1.0 (already in Cargo.lock via `url`; add `idna = "1.1"` to `crates/nono/Cargo.toml` only) | UTS 46 / punycode normalization | Approved by D-01; the WHATWG-aligned crate the `url` crate itself uses. Latest published 1.1.0 (2025-08-21), MSRV 1.57. [VERIFIED: crates.io API + Cargo.lock] |
| `sigstore-verify` / `sigstore-sign` / `sigstore-trust-root` | **0.15.0** (newest, published 2026-10-13); fallback 0.14.0 | Bundle verify / keyless sign / TUF trust root | Already the fork's sigstore stack; repository moved to `github.com/sigstore/sigstore-rust`. MSRV 1.86 (workspace is 1.95). [VERIFIED: crates.io API] |
| `url` | 2.5 (existing) | `url::Host::parse` for numeric IPv4 forms | Already a core dep; handles `0xa9fea9fe`, `2852039166`, and trailing-dot IPv4 (measured). [VERIFIED: probe run this session] |

### Supporting
| Library | Version | Purpose | When to Use |
|---------|---------|---------|-------------|
| `cargo-audit` | 0.22.1 (installed on host) | Advisory scan; CI runs plain `cargo audit` (`.github/workflows/ci.yml:643-647`, `Makefile:167`) | NETH-06 verification command. |
| `cross` / `cargo-zigbuild` / Docker | installed; Docker engine 29.7.2 running | Cross-target clippy gate (D-04) | Every plan touching a gated file, plus the two dependency plans. |
| `maturin` + `pytest` | on PATH (`maturin`, `pytest`); nono-py uses `uv run` per its Makefile | nono-py rebuild + tests (D-20c) | NETH-07 only. |

### Alternatives Considered
| Instead of | Could Use | Tradeoff |
|------------|-----------|----------|
| `idna::uts46::Uts46::to_ascii` + `AsciiDenyList::URL` | `idna::domain_to_ascii` | **Rejected: accepts NUL and space (measured).** `domain_to_ascii_strict` rejects real-world names containing `_` or leading/trailing hyphen patterns and verifies DNS length; too strict for an egress filter that must still match what clients send. |
| `idna::uts46` + explicit post-checks | `url::Host::parse` alone | `Host::parse` also percent-decodes (`ex%41mple.com` becomes `example.com`) and tolerates `a..b`; use it only to detect numeric-IPv4 forms. |
| Closure-injected resolver | `async_trait` resolver trait / `cfg(test)` hook | Trait objects add a dependency/dyn dispatch; a cfg(test) hook means the tested code differs from shipped code. Closure keeps one code path. |
| Hand-written chunked decoder for #1976 | `httparse::parse_chunk_size` | `httparse` is not a direct dep of nono-proxy; the fork already has `reverse::decode_chunked_body` (`reverse.rs:2052`) with bounds and tests: reuse it. |

**Installation (only change):**
```bash
# crates/nono/Cargo.toml  [dependencies]   (Cargo.lock already pins idna 1.1.0; lock gains no new crate)
idna = "1.1"
```

**Version verification:**
```bash
curl -s https://crates.io/api/v1/crates/sigstore-verify | python -c "import sys,json;print(json.load(sys.stdin)['crate']['max_stable_version'])"   # 0.15.0 (2026-10-13)
curl -s https://crates.io/api/v1/crates/idna                                                                                                    # newest 1.1.0 (2025-08-21)
```
sigstore versions published: 0.8.0 2026-05-21, 0.9.0 06-17, 0.10.0 06-29, 0.11.0 07-08, 0.12.0 and 0.13.0 09-23, 0.14.0 09-29, 0.15.0 10-13. Versions >= 0.12 carry `rust-version = 1.86`. [VERIFIED: crates.io API]

## Package Legitimacy Audit

> `slopcheck` is installed on this host but its `install` subcommand installs packages as a side effect and it targets npm/PyPI, so it was NOT run against crates. Every package here is an existing dependency of the workspace (no new crate name enters the workspace), which is the strongest available signal. Registry metadata was checked directly.

| Package | Registry | Age | Downloads | Source Repo | slopcheck | Disposition |
|---------|----------|-----|-----------|-------------|-----------|-------------|
| idna | crates.io | 10 yrs (2016) | 1.04 B total | github.com/servo/rust-url | not run (existing lock entry) | Approved by D-01; promote transitive to direct |
| sigstore-verify | crates.io | ~11 mo (2025-11) | 1.5 M total / 1.17 M recent | github.com/sigstore/sigstore-rust | not run (existing dep) | Approved (existing dep, version bump) |
| sigstore-sign | crates.io | ~11 mo | 342 K / 228 K recent | github.com/sigstore/sigstore-rust | not run (existing dep) | Approved (existing dep, version bump) |
| sigstore-trust-root | crates.io | ~11 mo | 1.7 M / 1.3 M recent | github.com/sigstore/sigstore-rust | not run (existing dep) | Approved (existing dep, version bump) |

**Packages removed due to slopcheck [SLOP] verdict:** none (not run).
**Packages flagged [SUS]:** none identified. Transitive lock churn from the sigstore bump added `borsh`, `defmt`, `jiff-core`, `zlib-rs`, `core_detect`, `glob`, `toml_edit`, `pkg-config`, `rand_pcg`, `proc-macro-crate`, `jsonschema-regex` and removed 21 wasm/x509-tsp-era crates in a scratch copy (this figure includes a full `cargo update`; the sigstore-only delta is smaller). The planner should still gate the NETH-07 lockfile diff behind a human review of new crate names, per the package-install gate noted in the UPST13 review.

## Architecture Patterns

### System Architecture Diagram

```
 request host:port (CONNECT / reverse upstream / forward HTTP / external CONNECT)
        |
        v
 [1] normalize_host(raw)  --Err(class)--> DENY (audit: "unnormalizable host", never matched, never resolved)   [core net_filter]
        | canonical name (or canonical IP)
        v
 [2] HostFilter::check_name(canon, port)   (pure, no I/O)                                             [core net_filter]
        |-- cloud-metadata name list (post-normalization) ---> DENY
        |-- deny_hosts / deny_suffixes (bare = all ports) ----> DENY
        |-- deny_host_ports / deny_suffix_ports (port-scoped) -> DENY       <- evaluated BEFORE allowlist
        |-- strict & empty allowlist ------------------------> DENY (not allowed)
        |-- allowlist non-empty & no match ------------------> DENY (not allowed)
        v  (name admitted; allow-all mode reaches here too)
 [3] ProxyFilter resolver(canon:port)      <- the ONLY place lookup_host is called; closure-injected   [nono-proxy filter.rs]
        |-- error or zero addresses -------------------------> DENY (explicit resolution-failure reason)   (D-09)
        v
 [4] HostFilter::check_resolved(addrs)     link-local IP + metadata IP checks                           [core]
        |-- any bad IP --------------------------------------> DENY
        v
 CheckResult{ Allow, resolved_addrs }  --> caller connects to resolved_addrs ONLY (rebinding guard, keep)
```

### Recommended Project Structure
```
crates/nono/src/net_filter.rs        # + normalize_host, HostEntry parse (allow/deny), CLOUD_METADATA_HOSTS (single list),
                                     #   HostFilter::check_name / check_resolved; check_host(host, port?, ips) composes both
crates/nono-proxy/src/filter.rs      # ProxyFilter::check_host(host, port) keeps its name/signature; adds
                                     #   check_host_with_resolver(host, port, resolver) used by tests
crates/nono-proxy/src/config.rs      # validate_no_proxy_* call the core normalizer; ALWAYS_DENIED_HOSTS re-exported from core
crates/nono-proxy/tests/             # recording-resolver integration tests (both modes)
crates/nono-proxy/src/config/endpoint_regression.rs  # pattern to copy for a host-normalization literal-verdict corpus
```

### Pattern 1: One normalizer, strict recipe (measured)
**What:** `normalize_host(raw) -> Result<NormalizedHost, HostClass>` where `NormalizedHost` is `Domain(String)` or `Ip(IpAddr)`.
**Recipe (each step verified by the probe in Code Examples):**
1. Reject empty input, any `char::is_control()` and any whitespace (NUL passes plain `domain_to_ascii`, so this is mandatory, not redundant).
2. If wrapped in `[` `]`, parse the inside as `Ipv6Addr` and return `Ip` (the URL deny-list rejects `[`/`]`/`:` so IPv6 must be handled first).
3. `Uts46::new().to_ascii(bytes, AsciiDenyList::URL, Hyphens::Allow, DnsLength::Ignore)`. This lowercases, maps fullwidth/ideographic dots to `.`, converts IDN to punycode, deletes soft hyphen / zero-width space, and rejects `%`, `:`, `/`, `@`, `\`, space.
4. Strip **exactly one** trailing `.`; then reject if empty, starting with `.`, or containing `..` (empty label).
5. If `url::Host::parse(&canon)` returns `Host::Ipv4(ip)` return `Ip(IpAddr::V4(ip))` (turns `0xa9fea9fe`, `2852039166`, `169.254.169.254.` into `169.254.169.254`).
6. Optionally cap total length at 253.
**Wildcards:** handle `*.` prefix outside the normalizer: strip it, normalize the remainder, re-attach `.`; bare `*` is its own accepted form; `*` anywhere else is a malformed-entry error.
**Use the canonical string for DNS and for connect-address lookup too**, not the raw input.

### Pattern 2: Split the decision at the I/O boundary (D-10)
**What:** `HostFilter` exposes a pure `check_name(canon, port) -> Option<FilterResult>` (`Some(deny)` or `None` = proceed) and `check_resolved(canon, ips)`; the existing `check_host(host, ips)` is kept as their composition so `query_ext.rs:268-273`, `machine_policy.rs` tests and the `nono-proxy` unit tests keep compiling.
**Why:** allow-all mode still needs deny + metadata before DNS (D-10), and strict/allowlist denials need to happen before DNS (NETH-01). `FilterResult::DenyNotAllowed` is produced by `check_name` in allowlist mode, so a non-allowed name never reaches the resolver.

### Pattern 3: Closure-injected resolver (recommended test seam)
```rust
// crates/nono-proxy/src/filter.rs  (shape only)
pub async fn check_host(&self, host: &str, port: u16) -> Result<CheckResult> {
    self.check_host_with_resolver(host, port, |target| async move {
        tokio::net::lookup_host(target).await.map(|it| it.collect::<Vec<SocketAddr>>())
    }).await
}

pub(crate) async fn check_host_with_resolver<R, Fut>(&self, host: &str, port: u16, resolve: R)
    -> Result<CheckResult>
where
    R: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = std::io::Result<Vec<SocketAddr>>>,
{ /* normalize -> check_name -> resolve(format!("{canon}:{port}")) -> check_resolved */ }
```
A test passes a closure that pushes the received target into an `Arc<Mutex<Vec<String>>>` (or bumps an `AtomicUsize`) and asserts it stayed empty. Keep `check_host` (name and `(host, port)` signature) unchanged: **`crates/nono-proxy/tests/spiffe_integration.rs:246-291` source-scans handler bodies for the literal `ctx.filter.check_host(` and its byte position relative to the credential mint**; renaming it silently weakens that guard test.

### Pattern 4: Fail-closed fallible constructors (D-06)
`HostFilter::new/new_strict/with_denied_hosts` are infallible `-> Self` today, so a malformed *deny* entry would be silently dropped (fail-open). Add `try_new`, `try_new_strict`, `try_with_denied_hosts` returning `Result<Self, NonoError>` and migrate every caller, then remove (or `#[deprecated]`-forbid) the infallible forms. Callers found by grep: `server.rs:626-636` (the real one), `filter.rs:34-65`, `query_ext.rs:268-270`, `machine_policy.rs:1424` (test), plus tests. `nono-py` and `nono-ts` do not reference `HostFilter`/`ProxyFilter` (grepped).

### Anti-Patterns to Avoid
- **Matching the canonical name but resolving the raw string.** Differential parsing: the filter decides on `example.com` while `getaddrinfo` sees `exam<U+00AD>ple.com`.
- **Fixing only `HostFilter` while `config.rs` keeps `normalise_no_proxy_host`** (`config.rs:439-442` lowercases and brackets only; `host.ends_with('.')` is a hard error at `:439`). D-07 requires all three to agree.
- **Keeping two metadata lists.** Core `DENY_HOSTS` (`net_filter.rs:98-102`) lacks `fd00:ec2::254`; proxy `ALWAYS_DENIED_HOSTS` (`config.rs:482-487`) has it. Export one `pub const` from core and consume it in `nono-proxy`.
- **Treating `*evil.com` as valid.** `HostFilter::new` does `strip_prefix('*')` (`net_filter.rs:142,198`), so `*evil.com` becomes suffix `evil.com` and matches `notevil.com`. The D-06 entry grammar must require `*.` + valid domain (or bare `*`).

## Don't Hand-Roll

| Problem | Don't Build | Use Instead | Why |
|---------|-------------|-------------|-----|
| IDNA / punycode / case folding | custom char tables | `idna::uts46::Uts46` | UTS 46 mapping table is large and versioned. |
| Numeric IPv4 forms (hex/octal/decimal) | regex or manual parse | `url::Host::parse` result `Host::Ipv4` | Matches WHATWG semantics that clients and resolvers follow. |
| Chunked transfer decode for token responses | new decoder | `reverse::decode_chunked_body` (`reverse.rs:2052`) | Already bounded, has overflow and CRLF checks. |
| Port-range merge | new merge | `capability::merge_port_ranges` (`capability.rs:882`) | Existing, tested, saturating. |
| Pack trust check | new verification | `profile_runtime::verify_profile_packs` / `verify_pack_trust` | The Phase 121 gate. |
| Advisory scanning | script | `cargo audit` (CI already runs it) | Source of truth for NETH-06. |

**Key insight:** every hazard in this phase is a *differential* between two code paths that should agree (validation vs enforcement, normalized vs raw, CLI parse vs proxy start). Prefer single shared functions over parallel implementations.

## Common Pitfalls

### Pitfall 1: D-12 trips on CLI-generated entries
**What goes wrong:** `proxy_runtime.rs:389-396` pushes `route.upstream.strip_prefix("https://")` into `plain_hosts`; an upstream such as `https://localhost:8443` yields `localhost:8443`, which the new "`host:port` in an allow list is fatal" rule would reject at proxy start even though the user wrote nothing wrong.
**How to avoid:** strip the port from internally derived entries (or build a typed entry, not a string) before the allow list is validated; apply D-12 only to user-supplied sources (flags, profile `allow_domain`, network-policy JSON). Add a test for an endpoint route whose upstream has a port.
**Warning signs:** a profile with an endpoint-scoped `allow_domain` on a non-default port fails to start after the change.

### Pitfall 2: D-12 is a behaviour break the fork currently documents the other way
**What goes wrong:** `network_policy.rs:498-513` (`collect_allow_domain_port_warnings`) and `sandbox_prepare.rs:20-25` tell users "nono now ignores ports in allow-domain rules"; `expand_proxy_allow` (`:372-377`) silently strips. Existing users with `host:443` allow entries start failing.
**How to avoid:** replace the warning path with the fatal error (delete `print_allow_domain_port_warnings` and tests at `network_policy.rs:1321,1337` or invert them), keep the error text naming the entry and the fix (use the bare host; port-scoped allow is not supported), and list it in the v0.81.0 notes input. No built-in data file uses a `:port` list entry (`crates/nono-cli/data/*.json` scanned).

### Pitfall 3: `expand_proxy_deny` strips ports today
`network_policy.rs:401-407` converts `deny host:443` into a bare-host deny. After NETH-03 it must preserve the port (and parse `[v6]:port`). Allow-side stripping is replaced by the fatal error (D-12), not preserved.

### Pitfall 4: D-09 vs the external (enterprise) proxy path
`external.rs:130` calls `ctx.filter.check_host(&host, port)` only as a policy gate; the connection then goes to the enterprise proxy, which resolves the name itself. Denying on local resolution failure would break internal corporate names resolvable only by the upstream proxy. **Recommend** adding a `check_name_only` entry for `external.rs` (pre-DNS verdict only, no local lookup, which also removes the local DNS leak for that mode) and applying D-09 to direct-connect paths (CONNECT, reverse, forward HTTP). This needs operator confirmation (Open Question 2).

### Pitfall 5: CONNECT already 502s on an empty address list
`connect.rs:100-114` returns 502 with an audit entry when `resolved_addrs` is empty, after `check_host` returned Allow. D-09 moves that to a filter denial with an explicit reason; keep the 502 branch as unreachable-by-construction defence in depth and do not drop its audit write.

### Pitfall 6: a source-scan guard test pins the call shape
`spiffe_integration.rs:246-291` asserts `ctx.filter.check_host(` precedes the credential mint in three handlers (reverse.rs:385, :702, :1051). Keep the call literal and ordering.

### Pitfall 7: Port-range validation redundancy
With `start != 0` already enforced, `end == 0` implies `end < start`, so the two checks overlap. Still implement both with distinct messages (D-19). `manifest_convert.rs:95` and `profile_runtime.rs:887-892` already reject `start > end`; the new library check makes them defence in depth, not the only gate.

### Pitfall 8: WFP comment documents the opposite of D-19
`nono-wfp-service.rs:1575-1579` says "trust the already-validated (start, end) tuple as received". That comment (T-110-16) must be rewritten. `build_policy_filter_specs` (`:1242`) returns `Vec`, not `Result`, so failing the install requires changing it to `Result<Vec<_>, String>` and propagating at `install_wfp_policy_filters` (`:1697`, already `Result<_, String>`; `transaction` is dropped without commit on `?`, so a refused range installs nothing).

### Pitfall 9: nono-py breaks on `RouteConfig` field additions
Two exhaustive `RouteConfig` literals exist in nono-py (`src/proxy.rs:718`, `src/policy.rs:741`); `ProxyConfig` uses `..Default::default()` (`policy.rs:357`). nono-py depends on `../Nono/crates/...` (capital N) by path. Adding a field to `RouteConfig` forces edits in ~60 literals in this workspace (counted: config.rs 5, credential.rs 9, redact.rs 2, reverse.rs 3, route.rs 26, server.rs 15, spiffe_integration.rs 4, network_policy.rs 3, proxy_runtime.rs 2) and 2 in nono-py. See #1428 recommendation to avoid this.

### Pitfall 10: sigstore `default-features = false` drops the crypto backend
0.15 splits `aws-lc-rs` into a feature (`default = ["rustls","aws-lc-rs"]`). The fork's `default-features = false, features = ["tuf"]` must become `features = ["tuf", "aws-lc-rs"]` (verified compiles in a scratch copy).

### Pitfall 11: Wrong test selector passes with 0 tests
Verified selectors in Validation Architecture each ran >= 1 test this session. `nono-sandbox-cli` has no lib target: always `--bin nono` or `--bin nono-wfp-service`.

## Code Examples

### Measured `idna` 1.1.0 behaviour (probe run in a scratch copy, 2026-10-15)
```text
input                        AsciiDenyList::URL           AsciiDenyList::EMPTY (= domain_to_ascii)
"Example.COM."               ok "example.com."            ok "example.com."
"example.com.."              ok "example.com.."           ok  (must be rejected by the empty-label check)
"exa\0mple.com"              ERR                          ok "exa\0mple.com"   <-- NUL accepted without URL list
"ex ample.com"               ERR                          ok
"bücher.de"                  ok "xn--bcher-kva.de"        ok
"xn--" / "xn--zz"            ERR                          ERR
"EXAMPLE。com" (U+3002)      ok "example.com"             ok
"example。" (trailing U+3002) ok "example."               ok  (so strip the dot AFTER idna)
"metadata．google．internal" ok "metadata.google.internal"  (fullwidth dots)
"exam\u{ad}ple.com"          ok "example.com"             (soft hyphen deleted)
"\u{200b}example.com"        ok "example.com"             (zero-width space deleted)
"ex%41mple.com"              ERR                          ok (raw)   ; url::Host::parse -> "example.com"
"[::1]"                      ERR                          ok  -> handle IPv6 literal before idna
"example.com:443"            ERR                          ok  -> split port before normalizing
"0xa9fea9fe" / "2852039166"  ok (unchanged string)        url::Host::parse -> Ipv4 169.254.169.254
"169.254.169.254."           ok "169.254.169.254."        url::Host::parse -> "169.254.169.254"
"a_b.example.com"            ok                           (underscore allowed; good for existing allow lists)
"" / "."                     ok "" / "."                  -> reject via empty-label rule
```

### Recording-resolver test (shape)
```rust
// Source: pattern derived from this research; seam defined in Pattern 3
let calls = Arc::new(Mutex::new(Vec::<String>::new()));
for mode in [ProxyFilter::allow_all().with_denied_hosts(&["evil.com".into()]),
             ProxyFilter::new(&["*.good.com".into()]).with_denied_hosts(&["evil.com".into()])] {
    for h in ["evil.com", "EVIL.com.", "evil.com.", "xn--...-punycode-of-a-denied-idn",
              "metadata.google.internal.", "METADATA.GOOGLE.INTERNAL", "169.254.169.254.", "0xa9fea9fe",
              "bad\0host", "a..b"] {
        let c = calls.clone();
        let r = mode.check_host_with_resolver(h, 443, move |t| async move {
            c.lock().unwrap().push(t); Ok(vec![]) }).await?;
        assert!(!r.result.is_allowed(), "{h}");
    }
}
assert!(calls.lock().unwrap().is_empty());   // zero resolver calls
```

### Port-range validation (library)
```rust
// capability.rs, both allow_localhost_port_range (~:1164) and add_localhost_port_range (~:1348)
if start == 0 { /* existing */ }
if end == 0 { return Err(NonoError::ConfigParse("port range ending at 0 is invalid".into())); }
if end < start { return Err(NonoError::ConfigParse(format!("port range {start}-{end} is inverted: end must be >= start"))); }
```

## Per-PR Disposition Table (NETH-05, D-18)

| PR | Fork evidence (symbol level) | CONTEXT default | Researched disposition |
|----|------------------------------|-----------------|------------------------|
| #1497 credential must not enable host filter | `build_proxy_config_from_flags` (`proxy_runtime.rs:340-440`) never adds credential-route upstreams to the allowlist; only `endpoint_routes` upstreams are pushed (`:389-396`), and those exist only when `allow_domain` is already non-empty. Credential-only config therefore yields empty `allowed_hosts` and `ProxyFilter::allow_all()` (`server.rs:626-634`). A credential route to an unlisted upstream under an active allowlist is refused at request time (`reverse.rs:385-402`, 403). | ABSORB; D-16 hard error | **ALREADY SAFE (fork-native).** The absorbed-code path would *add* credential upstreams to an active allowlist (a widening); do not port that. Add two characterization tests (credential-only stays allow-all; credential upstream is NOT auto-added). These are green on the pre-change fork, so they are an explicit D-04 exception. **Operator call:** D-16's hard error has no flag combination to reject; see Open Question 1. |
| #1392 upstream proxy + block-net | Fork warns and returns `BlockAll` at `proxy_runtime.rs:184-204` for any `would_activate` (credentials, allow_domain, profile, upstream proxy). Profile `network.block` + proxy config instead yields strict proxy mode (`:206-209`). | ABSORB; hard error | **ABSORB, scoped to upstream proxy only.** Error when (`--block-net` or profile `network.block`) AND (`--upstream-proxy` or profile `upstream_proxy`), naming both flags and the fix. Keep the existing warn path for `--block-net` + allow_domain/credentials (not part of the PR) unless the operator widens D-16. Must run on `nono run`, `nono shell` dry-run and launch (callers: `command_runtime.rs`, `launch_runtime.rs`). |
| #1428 per-route rate limiting | `RouteRateLimiter`, `RouteRateLimitConfig`, `rate_limit.rs`: 0 hits. | ABSORB adapted | **ABSORB, adapted.** Recommend carrying limits in `ProxyConfig` (map keyed by route prefix, `#[serde(default)]`) and the profile's `CustomCredentialDef`, **not** a new field on `RouteConfig` (avoids ~62 literal edits and nono-py E0063). Token bucket with bounded delay then 429; load-time error on zero/negative/over-cap values; audit reason carries route id only. No `tls_intercept` code (fork has none). |
| #1789 declarative credentials from profiles | The fork has no `credential_providers`/`credential_routes` (explicitly not ported: `profile/credential_provider.rs:10-14`). `nono proxy --profile` already projects `net.custom_credentials` and `resolved_credentials()` (`proxy_command.rs:132-136`). **Real gap:** `build_launch_options` calls `profile::load_profile(name)` and never `verify_profile_packs` (only `profile_runtime.rs:1033` in the `run` path calls it), so a pack-sourced profile contributes credential routes to the standalone proxy unverified. | ABSORB from verified sources | **ADAPT: close the trust gap, no new data model.** Call `verify_profile_packs(&loaded.packs, &loaded)` (make it `pub(crate)`) in `proxy_command::build_launch_options` before reading `custom_credentials`/`allow_domain`; confirm `validate_profile_custom_credentials` (`profile/mod.rs:1640`) runs for every source; test with an unverified/missing-lockfile pack. |
| #1913 jwt-bearer token_url query | `exchange_jwt_assertion` builds `path_with_query` (`oauth2.rs:665-673`), identical to `exchange_token` (`:231-238`). | ABSORB | **ALREADY PRESENT.** Add one regression test (query string on the wire for jwt-bearer); green pre-change, D-04 exception. |
| #1976 chunked token responses | No chunk handling in `oauth2.rs` (grep: 0 hits) in either `exchange_token` (`:264-292`) or `exchange_jwt_assertion` (`:696-725`); a chunked body fails JSON parse. `reverse::decode_chunked_body` exists (`reverse.rs:2052`) and `reverse.rs:2108-2131` parses a `chunked` header flag. | ABSORB | **ABSORB (fork has the defect in both exchange paths).** Share one response-body helper that honours `Transfer-Encoding: chunked` via the existing decoder, keeps `MAX_TOKEN_RESPONSE`, never echoes the body in errors. |
| #1682 audit buffer for `--no-audit` | `audit::push_event(Option<&SharedAuditLog>)` already no-ops on `None` (`audit.rs:118`), but `server.rs` always allocates `SharedAuditLog` (`new_audit_log`, `audit.rs:70`) with a 4096 cap that logs WARN when full (`audit.rs:17,124`). `--no-audit` exists (`cli.rs:2929`). | ABSORB | **ABSORB** `ProxyConfig.enable_network_audit` (serde default true), pass `None` when disabled. `ProxyConfig` uses `..Default::default()` in nono-py, so no binding break. |
| #1766 audit buffer off for standalone `nono proxy` | `proxy_command.rs:226-290` deliberately drains the buffer into an `AuditSink` (WR-12: "the one mode with no kernel enforcement" must not lose its audit trail). The referenced PR disables the buffer instead. | ABSORB | **SKIP (fork-preserve, conflicts with WR-12).** Disabling the buffer removes the only record for standalone proxy mode. The 30 s drain already prevents the overflow warning in normal use. |
| #1686 `--extends` on `nono proxy` | `nono run --extends` and `load_profile_with_extends` do not exist in the fork (grep: 0 hits); `--extends` exists only on `profile init` (`cli.rs:1684`). Profile JSON `extends` key already composes profiles. | ABSORB | **DEFER / reclassify.** The PR assumes a `run --extends` surface the fork lacks; absorbing means a new CLI feature on both commands. Recommend recording DEFER with this evidence; operator can re-promote. |
| #1606 own capability-state file | Fork writes the state file under `std::env::temp_dir()` (`execution_runtime.rs:49-58`) and exports `NONO_CAP_FILE` (`exec_strategy_windows/launch.rs:845-849`); no grant is added anywhere for it (grep `cap_file` in `exec_strategy_windows/`, `execution_runtime.rs`: env/cleanup only). Low-IL children read it freely: `NO_READ_UP` does not block reads and a Low-IL reader reads the identical file (`sandbox/windows.rs:2125-2137`, ADR-65). The AppContainer arm would need a package-SID read ACE; the fork already has the mechanism (`grant_sid_read_on_path`, `windows.rs:1990`) but applies it only to the supervisor rendezvous file. | decide from code read | **SKIP in Phase 122** (MEDIUM confidence). It is an availability defect for `nono why --self` only, not a hardening item, and the Unix fix (`FsCapability::new_file`) does not map to the Windows mechanism. Record as a follow-up for the AppContainer arm (`grant_sid_read_on_path(cap_file, package_sid)` + revoke on drop) in the Windows verification SPEC. |

## Entry points for fatal load errors (D-06, D-12)

| Entry point | Where | Raise error at |
|-------------|-------|----------------|
| `--allow-domain` | `proxy_runtime.rs:51-73` (`parse_allow_domain_arg`), merged at `:293` and `proxy_command.rs:146-150` | after parse, before `partition_allow_domain` |
| `--deny-domain` | `proxy_runtime.rs:300` merge, `proxy_command.rs:154` | before `expand_proxy_deny` |
| Profile `network.allow_domain` / `deny_domain` / `no_proxy` / `upstream_bypass` | `profile/mod.rs` (`validate_profile_no_proxy` at `:1719`; extend this validation step), `profile_runtime.rs:1085-1110`, `profile_cmd.rs` (profile validate) | profile load, so `nono profile validate` also fails |
| Network-policy groups (`network-policy.json`) | `network_policy.rs:358-418` (`expand_proxy_allow/deny`) | embedded data: add a unit test over the whole embedded policy |
| Machine policy (HKLM) allowlist | `machine_policy.rs:349` (`raw_allowlist`) -> `agent_daemon/mod.rs:403-470` -> `nono-agentd.rs:384-412` | `server::start` error must abort daemon startup (existing fail-secure convention) |
| Direct library/binding callers (`ProxyConfig` JSON, nono-py) | `nono_proxy::server::start` (`server.rs:626-636`) | last choke point: `start()` returns `Err` from the fallible constructors |
| `nono why` | `why_runtime.rs:52`, `query_ext.rs:268-273` | map error to a user error; do not default to allow-all |

## State of the Art

| Old (sigstore 0.8) | New (0.15.0) | Where in fork | Notes |
|--------------------|--------------|---------------|-------|
| `sigstore_verify::verify_with_key(bytes, bundle, &DerPublicKey, root)` | `verify(bytes, bundle, &PublicKeyVerificationPolicy::new(key), root)`; policy **defaults to tlog verification** | `bundle.rs:437` (`verify_bundle_keyed`) | `verify_bundle_keyed` has no production caller (only definition + re-export, `trust/mod.rs:45`). Either delete it or call `.skip_tlog_unsafe()` explicitly, because fork keyed bundles carry no tlog entries (`signing.rs:258-262`). |
| `VerificationPolicy::default()` / `::with_issuer(..)` | no `Default` (compile_fail doc); `any_identity()`, `new(identity, issuer)`, `require_issuer()` | `package_cmd.rs:748`, `profile_runtime.rs:641`, `trust_cmd.rs:1060,1255`, `trust_intercept.rs:373`, `trust_scan.rs:577,1075`, `bundle.rs:1147,1161` | `default()` -> `any_identity()` preserves semantics exactly (cert chain, SCT, tlog all on). Do not silently tighten or loosen. |
| `VerificationKey::from_spki(&key, scheme)` | `from_spki_with_scheme(&key, scheme)` (new 1-arg `from_spki(&key)` infers) | `bundle.rs:490`; **nono-py** `src/override.rs:~760` | |
| `verify_prehashed(&Sha256Hash, &sig)` | `verify_prehashed(&[u8], &sig)` | **nono-py** `src/override.rs:~765` | |
| `Bundle { .. }` struct literal, `String` media type, `tlog_entries` field | `Bundle::new(MediaType, VerificationMaterial::new(content), SignatureContent)`; structs `#[non_exhaustive]` | `signing.rs:255-262`, `:540-546`, tests at `:694,708,859,966,982` | |
| `VerificationMaterialContent::PublicKey { hint }` | `PublicKey(PublicKeyIdentifier)` + `PublicKeyIdentifier::new(hint)` | `bundle.rs:702`, `signing.rs:258` | `match` over this enum now needs a wildcard arm: make it fail closed (error), not a default. |
| `DsseEnvelope::new(ty, payload, vec![sig])`; multi-signature allowed | single `DsseSignature`; **multi-signature envelopes fail to parse** | `signing.rs:245,525` | Fail-secure behaviour change for third-party bundles; the fork only mints single-signature envelopes. |
| `parse_certificate_info(&[u8])` | takes `&DerCertificate` | `bundle.rs:747,1010` | |
| TUF `valid_for.end` as `String` | `jiff::Timestamp` | `bundle.rs:276,303` (`check_trusted_root_freshness`) | WR-05 ISO-prefix guard becomes unnecessary; rewrite on `Timestamp` comparison. |
| consts `DEFAULT_TUF_URL`, `PRODUCTION_TUF_ROOT` | `SigstoreInstance::PublicGood.tuf_url()` / `.tuf_root()`; `TRUSTED_ROOT_TARGET` still exported | `trust_refresh.rs:58,342,369` | The embedded root anchor is whatever the crate ships; re-run `setup_trust_root.rs` and the TUF fixture tests. |
| `SigningContext::with_config(..)` / `production()` sync | `SigningContext::production()` is `async`, then `.signer(token)` | `trust_cmd.rs:423-435`, `tools/sign-fixture/src/main.rs:139` | `sigstore_sign::SigningConfig` and `sigstore_oidc::get_identity_token` no longer at crate root. |
| `KeyPair::EcdsaP256` (enum-style) | `KeyPair::generate_ecdsa_p256()` | `trust_cmd.rs:1569` (test) | |
| `sigstore-trust-root =0.9.0` side-by-side pin (no runtime effect, `crates/nono/Cargo.toml:67-73`) | remove the pin; one trust-root version via `sigstore-verify` | `crates/nono/Cargo.toml:73`, `nono-cli/Cargo.toml:106` | Resolves the dual-version note recorded in 99-HUMAN-UAT WR-01. |

**Trial compile result (scratch copy, not committed):** `nono-sandbox` lib: 19 first-wave errors -> 8 edit sites (all in `trust/bundle.rs`, `trust/signing.rs`; `dsse.rs`, `policy.rs`, `audit.rs`, `state.rs` needed no change) -> compiles; lib tests: 7 more errors in `signing.rs` tests; `nono-sandbox-cli --bin nono`: 9 errors (`trust_refresh.rs`, `package_cmd.rs`, `profile_runtime.rs`, `trust_cmd.rs` x4, `trust_scan.rs` x2); `sign-fixture`: 3 errors; `../nono-py` `override.rs`: the two calls above. Wire-format evidence: an April-2026 keyed bundle (`~/.nono/audit/20260429-160254-42364/audit-attestation.bundle`, produced by the then-current sigstore stack) **parses and its signer identity, predicate type and digest extract correctly under 0.15** (probe test, passed).

**Not measured (state honestly):** signature verification of that old bundle (its public key is in the keystore, not on disk), keyless chain verification across versions (no committed keyless fixture; keyless bundles are minted in CI), and the full test suites under 0.15.

**Behavioural changes in 0.12-0.15 that the acceptance bar must exercise** [CITED: sigstore-verify CHANGELOG 0.12.0-0.15.0]: signature timestamps are now authenticated and log entries bound to the bundle; clock skew removed; multi-signature DSSE unrepresentable; managed-key verification tightened; RFC 3161 timestamps verified with managed keys. Keyless bundles that 0.8 accepted could be rejected. This is why D-20(a) needs a real keyless fixture where one can be had (see Wave 0).

**Deprecated/outdated:** CLAUDE.md's "Rust 1.82" statement is stale; `Cargo.toml` `rust-version = "1.95"`, `rust-toolchain.toml` channel 1.98.1.

## Dependency refresh (NETH-06) - measured

`cargo audit` on current lockfile (cargo-audit 0.22.1): **9 vulnerabilities** = 5 against `quinn-proto 0.11.15` (patched >= 0.11.17/0.11.18) and 4 against `rustls 0.23.39` (patched >= 0.23.45/0.23.46); warnings: unsound `event-listener 5.4.1` (RUSTSEC-2026-0221, patched >= 5.4.2), unsound `anyhow 1.0.102` (patched >= 1.0.103), yanked `chacha20 0.10.0`, plus 5 unmaintained crates with no fix available (`async-std` via dev-dep `httpmock`, `fxhash` and `paste` via `tracing-etw`, `rustls-pemfile` direct in nono-proxy, `unsafe-libyaml` via `serde_yaml_ng`). `h2 0.4.19` and `aws-lc-rs 1.17.0` are not flagged now; both have newer patch versions (h2 0.4.20, aws-lc-rs 1.18.2).

Reachability (`cargo tree -i`): `quinn-proto` is **not in any resolved build graph** (lockfile-only, so only the lock update clears the scan); `event-listener 5.4.1` is dev-only (`httpmock` -> `async-std`); `rustls` and `aws-lc-rs` are live (`nono-sandbox-proxy` uses the `ring` provider; `aws-lc-rs` comes via `nono-sandbox-cli`/sigstore).

Fix: all by semver-compatible updates. Dry-runs this session:
```bash
cargo update -p rustls --precise 0.23.46        # pulls aws-lc-rs 1.18.2, aws-lc-sys 0.46.0, rustls-webpki 0.103.15
cargo update -p quinn-proto -p event-listener@5.4.1 -p chacha20 -p anyhow -p h2
```
(plain `cargo update -p rustls` alone only reaches 0.23.43, which is still vulnerable.) In a scratch copy, `cargo update` + `cargo audit` reported **zero vulnerabilities, 5 allowed (unmaintained) warnings**, and the two existing ignores in `.cargo/audit.toml` were **not needed** (audit clean with the file removed). No semver-major bump is required and no ignore needs to be added, so D-21's stop condition is not triggered. The 5 unmaintained warnings do not fail CI (`cargo audit` without `--deny warnings`). Optional (not required): drop `rustls-pemfile` in nono-proxy for `rustls-pki-types` PEM parsing; `tracing-etw`/`serde_yaml_ng`/`httpmock` are third-party.

Prefer targeted updates over a full `cargo update` (the full update in the scratch copy touched ~214 packages, including `rand`, `jsonschema`, `reqwest`).

## Runtime State Inventory

Not a rename/refactor/migration phase: omitted. (One adjacent note: the WFP service holds installed filters in the OS; NETH-04 changes only how new installs are built.)

## Environment Availability

| Dependency | Required By | Available | Version | Fallback |
|------------|------------|-----------|---------|----------|
| rustc / cargo | all | yes | 1.98.1 (toolchain pinned by `rust-toolchain.toml`) | — |
| cargo-audit | NETH-06 | yes | 0.22.1 | `cargo install cargo-audit` |
| cross + Docker engine | linux-gnu clippy gate | yes | Docker 29.7.2 (server up) | documented-failure PARTIAL only |
| cargo-zigbuild + zig | apple-darwin clippy gate | yes | on PATH; target `x86_64-apple-darwin` installed | documented-failure PARTIAL only |
| maturin / pytest | NETH-07 (nono-py) | yes | `maturin` and `pytest` on PATH; `uv` not confirmed (nono-py Makefile uses `uv run`) | `maturin build` then `python -m pytest tests/` in a venv |
| `../nono-py` checkout | NETH-07 | yes (`path` deps point at `../Nono/crates/...`, resolves on this case-insensitive FS) | v0.70.0 | — |
| Network (crates.io, gh) | audit DB, sigstore fetch | yes | — | — |

**Missing dependencies with no fallback:** none.
**Note:** the cross-target gate must be run for plans touching files with cfg-gated Unix blocks. Files in this phase's scope with such blocks (count of matching cfg lines): `sandbox_prepare.rs` 25, `execution_runtime.rs` 21, `cli.rs` 21, `capability.rs` 16, `proxy_runtime.rs` 16, `profile_runtime.rs` 16, `profile/mod.rs` 16, `launch_runtime.rs` 11, `trust_scan.rs` 6, `query_ext.rs` 6, `command_runtime.rs` 6, `nono-wfp-service.rs` 6, `package_cmd.rs` 5, `manifest_convert.rs` 2, `audit.rs` (core) 2, `server.rs` (proxy) 1. **No cfg-gated Unix blocks** in: `net_filter.rs`, `trust/bundle.rs`, `trust/signing.rs`, all of nono-proxy except `server.rs`, `network_policy.rs`, `proxy_command.rs`, `trust_cmd.rs`, `trust_refresh.rs`. Recommendation: run both cross gates on **every** plan in this phase anyway for the two dependency plans (NETH-06, NETH-07), because a lock change can break only one target (the recorded v0.62.0/.1 failures were cfg-gated cross-target compile errors).

## File-overlap map (for wave serialization)

| Work item | Files (primary) | Overlaps with |
|-----------|-----------------|---------------|
| A. NETH-06 deps | `Cargo.lock`, `.cargo/audit.toml` | none (but rebuild everything) |
| B. NETH-04 ports | `crates/nono/src/capability.rs`, `crates/nono-cli/src/bin/nono-wfp-service.rs` | none (disjoint) |
| C. NETH-01/02 normalizer + pre-DNS | `nono/src/net_filter.rs`, `nono/Cargo.toml`, `nono-proxy/src/filter.rs`, `nono-proxy/src/config.rs` (no_proxy fns, `ALWAYS_DENIED_HOSTS`), `nono-cli/src/query_ext.rs`, `external.rs` (name-only call) | D (net_filter.rs, filter.rs, config.rs) |
| D. NETH-03 host:port + fatal load | `net_filter.rs`, `filter.rs`, `server.rs` (`start`), `network_policy.rs`, `sandbox_prepare.rs`, `proxy_runtime.rs`, `proxy_command.rs`, `profile/mod.rs`, `profile_cmd.rs` | C (serialize after C); F, G (proxy_runtime.rs, server.rs, config.rs, network_policy.rs) |
| E. #1976 chunked | `nono-proxy/src/oauth2.rs` (+ reuse of `reverse.rs` fn) | disjoint from C/D/F (if `reverse.rs` is not edited) |
| F. #1392/#1497 tests/#1789 gate/#1682 | `proxy_runtime.rs`, `command_runtime.rs`, `launch_runtime.rs`, `proxy_command.rs`, `profile_runtime.rs` (visibility), `nono-proxy/src/{audit,server,config}.rs`, `cli.rs` | D, G |
| G. #1428 rate limit | `nono-proxy/src/{config,route,server,reverse,credential}.rs`, `network_policy.rs`, `profile/mod.rs`, `nono-profile.schema.json`, nono-py compile check | D, F (server.rs, config.rs, network_policy.rs) |
| H. NETH-07 sigstore | `nono/Cargo.toml`, `nono-cli/Cargo.toml`, `tools/sign-fixture/*`, `trust/bundle.rs`, `trust/signing.rs`, `trust_*.rs`, `package_cmd.rs`, `profile_runtime.rs:641`, tests, `../nono-py/{Cargo.toml,Cargo.lock,src/override.rs}` | `Cargo.toml` of `crates/nono` (C adds `idna`): H after C; `profile_runtime.rs` (F) |

Suggested waves: W1 = A; W2 = B and C in parallel (disjoint); W3 = D; W4 = E and F in parallel (E disjoint from F); W5 = G; W6 = H alone (D-22). Apply the "read-before-write" check (memory lesson): D reads `net_filter.rs` symbols produced by C; G and F both read `ProxyConfig` shape in `config.rs`.

## Validation Architecture

### Test Framework
| Property | Value |
|----------|-------|
| Framework | Rust built-in harness (cargo test); `proptest` available in nono-cli; pytest for `../nono-py` |
| Config file | none per-crate; workspace `Cargo.toml`, `rust-toolchain.toml` (1.98.1) |
| Quick run command | `cargo test -p nono-sandbox --lib net_filter` (30 tests, verified) |
| Full suite command | `make ci` (clippy + fmt + tests); phase gate additionally `cargo test --workspace --all-targets` and both cross-target clippy gates |

### Phase Requirements -> Test Map
| Req ID | Behavior | Test Type | Automated Command (selector verified to run >= 1 test unless noted) | File Exists? |
|--------|----------|-----------|--------------------------------------------------------------------|-------------|
| NETH-01 | disallowed/denied name never reaches resolver, both modes | unit (async) | `cargo test -p nono-sandbox-proxy --lib filter::` (8 existing tests ran; new ones added here) | Wave 0: new recording-resolver tests |
| NETH-02 | trailing-dot / punycode / control-char / metadata variants denied; un-normalizable denied | unit + corpus | `cargo test -p nono-sandbox --lib net_filter` (30 existing) ; `cargo test -p nono-sandbox-proxy --lib config::` (92 existing) | Wave 0: host-normalization literal-verdict corpus (copy `config/endpoint_regression.rs` pattern) |
| NETH-02 (D-07) | no_proxy validation agrees with enforcement on name forms | unit | `cargo test -p nono-sandbox-proxy --lib config::` | Wave 0 |
| NETH-03 | host:port deny wins under wildcard allow; bare-host deny blocks all ports; allow `host:port` fatal | unit + CLI | `cargo test -p nono-sandbox --lib net_filter` ; `cargo test -p nono-sandbox-cli --bin nono network_policy::` (48 existing) ; `cargo test -p nono-sandbox-cli --bin nono proxy_runtime::` (31 existing) | Wave 0: new cases; update/replace tests `network_policy.rs:1321,1337` |
| NETH-04 | inverted / zero-end rejected on every platform | unit | `cargo test -p nono-sandbox --lib capability::tests::test_localhost_port_range` (3 existing) | Wave 0: add end==0, end<start, end==start cases for both entry points |
| NETH-04 | WFP emitter refuses ill-formed range, install fails | unit (windows-gated) | `cargo test -p nono-sandbox-cli --bin nono-wfp-service port_range` (2 existing; **Windows host only**) | Wave 0: new refusal test; on Linux/macOS the module is cfg-excluded, so also cover the range check as a pure fn if feasible |
| NETH-05 #1392 | block-net + upstream proxy errors, names both flags | unit | `cargo test -p nono-sandbox-cli --bin nono proxy_runtime::` | Wave 0 |
| NETH-05 #1497 | credential-only stays allow-all; upstream not auto-added | unit (characterization) | same | Wave 0 (green pre-change: documented D-04 exception) |
| NETH-05 #1789 | unverified pack cannot contribute credential routes via `nono proxy --profile` | unit | `cargo test -p nono-sandbox-cli --bin nono proxy_command::` | Wave 0 (verify the selector runs >= 1 test before relying on it) |
| NETH-05 #1428 | bucket delay then 429, bad config is load error, no secret in reason | unit | `cargo test -p nono-sandbox-proxy --lib` (full proxy lib, 418 tests) | Wave 0 + extend 121 no-leak needles |
| NETH-05 #1976 / #1913 / #1682 | chunked decode; query kept; audit toggle | unit | `cargo test -p nono-sandbox-proxy --lib oauth2::` ; `-- audit::` | Wave 0 (verify selectors) |
| guard | credential mint ordering source-scan still passes | integration | `cargo test -p nono-sandbox-proxy --test spiffe_integration` (6 tests, ~10 s) | exists |
| NETH-06 | audit clean | tool | `cargo audit` (exit 0; expect 5 unmaintained warnings) | n/a |
| NETH-07 (a) | golden bundle parses/extracts; keyed signature verifies | unit | `cargo test -p nono-sandbox --lib trust::` (194 existing) + new `crates/nono/tests/` golden test | **Wave 0: no golden bundle exists** |
| NETH-07 (b) | sign -> verify round trip | unit | `cargo test -p nono-sandbox --lib trust::signing` | exists (7 tests need API edits) |
| NETH-07 (c) | nono-py rebuilds, tests pass | integration | in `../nono-py`: `uv run maturin build` then `uv run pytest tests/ -v` (or `maturin develop` + `python -m pytest tests/test_override_apply.py tests/test_override_wiring.py`) | exists; baseline not measured this session |
| NETH-07 | trust-root refresh / extended trust bundle | integration | `cargo test -p nono-sandbox-cli --test setup_trust_root --test offline_verify_extended_trust_bundle --test keyless_verify --test keyless_offline_invariant --test audit_attestation` | exists |

### Sampling Rate
- **Per task commit:** the narrowest selector from the table above for the touched crate (all verified to run tests).
- **Per wave merge:** `cargo test -p nono-sandbox --lib && cargo test -p nono-sandbox-proxy && cargo test -p nono-sandbox-cli --bin nono`, plus `cargo fmt --all -- --check`.
- **Phase gate:** `make ci` equivalent (`make` itself is not installed on this host; run the underlying cargo commands), `cargo test --workspace --all-targets`, `cargo audit`, and both cross-target clippy gates; sequential perturbation proofs per D-04 recorded in a `122-PERTURBATION-EVIDENCE.md` following the 121 format.

### Wave 0 Gaps
- [ ] **Golden sigstore fixture (D-20a), minted BEFORE any sigstore edit:** run the current 0.8 code to produce (1) a key-signed DSSE bundle via `sign_statement_bundle`/`sign_files` plus its SPKI public key, committed under `crates/nono/tests/fixtures/` with a `.SOURCE` note (the April-2026 on-disk bundle has no recoverable key); (2) at least one real public-good keyless bundle + artifact + `public-good.json` trusted root copied from the sigstore-rust test data (`sigstore-verify-0.8.0/test_data/bundles/*.sigstore.json`, `trusted_roots/public-good.json`, Apache-2.0), with a test that verifies it under 0.8 first (green baseline). Without (2) the keyless chain/timestamp tightening in 0.12+ is unexercised.
- [ ] Recording-resolver tests (both modes) and a host-normalization literal-verdict corpus (RED first).
- [ ] Port-range cases for both entry points; WFP refusal test.
- [ ] D-12 fatal error tests (CLI flag, profile, embedded policy sweep).
- [ ] Characterization tests for #1497 and #1913 (green pre-change; document as D-04 exceptions in the plan).
- [ ] Record a nono-py baseline (`maturin build` + pytest on the pre-bump tree) so a failure after the bump is attributable.

## Security Domain

### Applicable ASVS Categories
| ASVS Category | Applies | Standard Control |
|---------------|---------|------------------|
| V2 Authentication | no (touches OAuth2 token exchange only incidentally) | existing token flow unchanged |
| V3 Session Management | no | — |
| V4 Access Control | yes | deny-before-allow, deny always wins, fail-closed on un-normalizable input |
| V5 Input Validation | yes | single shared normalizer (`idna` UTS 46 + explicit control-char rejection); fatal load errors for malformed entries; typed entry grammar |
| V6 Cryptography | yes | sigstore verification stays library-owned; never loosen verify (no `skip_*` flags without explicit decision); no hand-rolled crypto |
| V10/V14 Config & Dependencies | yes | `cargo audit` clean; no ignores without operator sign-off |

### Known Threat Patterns for this stack
| Pattern | STRIDE | Standard Mitigation |
|---------|--------|---------------------|
| DNS lookup of a disallowed name as an exfil channel | Information disclosure | decide on the name before any `lookup_host` (NETH-01) |
| Name variant bypass of deny/metadata list (trailing dot, punycode, invisible chars, fullwidth dots, numeric IPv4) | Tampering / Spoofing | normalize then match; resolve the normalized name |
| Differential between validation and enforcement | Tampering | same normalizer in HostFilter, ProxyFilter and no_proxy validation |
| Silently dropped malformed deny entry | Elevation of privilege | fallible constructors, fatal load |
| Inverted/zero-end port range emitted as ill-formed WFP range | Tampering / DoS | validate at build and again at the emitter; fail the install |
| Unverified pack contributes credential routes | Elevation of privilege | `verify_profile_packs` before any pack-sourced route (nono proxy path) |
| Secret/phantom value in audit or deny reasons | Information disclosure | route id only; extend 121 needles to rate-limit paths |
| Weakened bundle verification after a dependency bump | Spoofing | keep full-chain policy (`any_identity()` ≡ old `default()`), explicit tlog decision for keyed bundles, fail-closed wildcard arms on `non_exhaustive` enums |

## Assumptions Log

| # | Claim | Section | Risk if Wrong |
|---|-------|---------|---------------|
| A1 | The Windows AppContainer arm cannot read the cap-state file (no package-SID ACE is added); not exercised live. | Per-PR table #1606 | If wrong, SKIP is still fine; if the AppContainer arm matters to the operator, a follow-up is needed. |
| A2 | Keyless bundles produced by the 0.8 stack still verify under 0.15 given the 0.12+ timestamp/log-binding tightening. Only parse-level compatibility of a keyed bundle was measured. | State of the Art | Could force fallback to an older version; this is exactly what D-20(a) is for and why a real keyless fixture is a Wave 0 item. |
| A3 | Enterprise-proxy deployments exist that depend on proxy-side DNS for internal names, making D-09 harmful on `external.rs`. | Pitfall 4 | If no such users exist, apply D-09 uniformly (simpler). Needs operator confirmation. |
| A4 | The nono-py baseline test suite is green before the bump (not run this session). | Validation | A pre-existing red would be misattributed to the bump; Wave 0 baseline run covers it. |
| A5 | `rustls-pemfile` replacement is optional for "clean"; the 5 unmaintained warnings are acceptable because CI runs `cargo audit` without `--deny warnings`. | Dependency refresh | If the operator defines "clean" as zero warnings, 5 crates (3 third-party) cannot be fixed by this phase and would need an ignore/sign-off. |

## Open Questions

1. **D-16 for #1497 has nothing to reject.**
   - Known: the fork never adds credential upstreams to the allowlist (`proxy_runtime.rs`, `server.rs:626-634`); credential-only is already allow-all; a credential route to an unlisted upstream under an active allowlist 403s at request time.
   - Unclear: whether the operator wants a *load-time* error for "credential route upstream not covered by the active allowlist" (a UX hardening that matches D-16's spirit), or simply the disposition ALREADY SAFE plus characterization tests.
   - Recommendation: ALREADY SAFE + tests; offer the load-time coverage error as an optional small task. Do not port the auto-add behaviour.
2. **D-09 on the external (enterprise) proxy path.** Recommend a name-only check for `external.rs` (no local DNS, so no local resolution-failure deny and no local leak); confirm with the operator (Assumption A3).
3. **Definition of "cargo audit clean".** Zero vulnerabilities is achievable now with no ignores. Five unmaintained-crate warnings remain (not fixable here). Confirm warnings are acceptable, and that removing the two now-unneeded entries in `.cargo/audit.toml` is welcome (removal does not need D-21 sign-off; confirm with an audit run).
4. **sigstore target: 0.15.0 (2 days old) vs 0.14.0.** Recommend attempting 0.15.0 first (newest, includes an RFC 3161 fix, API closer to the stated pre-1.0 polish), with 0.14.0 as the first documented fallback. Both fit the workspace's `rust-version = 1.95` (sigstore MSRV is 1.86). Record the decision per D-20.
5. **#1686 reclassification and #1766 SKIP** (fork lacks `run --extends`; WR-12 conflict). Confirm both before the plan is finalized.
6. **Pack-sourced route trust for `nono proxy`** (#1789 adaptation): confirm adding the `verify_profile_packs` call is acceptable as the D-15 deliverable in place of a new data model.

## Project Constraints (from CLAUDE.md)

- Library is policy-free; the normalizer and entry grammar are primitives (OK in core), the decision of which entries to load is CLI policy.
- No `.unwrap()`/`.expect()` (`-D clippy::unwrap_used`); `#[allow(clippy::unwrap_used)]` only in test modules.
- Use `NonoError` and `?`; fail secure; config load failures fatal; no `unwrap_or_default()` on security config.
- Path/host handling by component comparison, never raw string `starts_with` on paths; canonicalize at the enforcement boundary.
- Arithmetic on security-critical values via `checked_`/`saturating_` (port-range counts).
- Tests that touch `HOME`/`TMPDIR`/env must save/restore.
- No `#[allow(dead_code)]` laziness; `#[must_use]` on critical Results.
- Cross-target clippy on both targets for any commit touching cfg-gated Unix files; Windows-host `cargo check` is not a substitute.
- Every commit needs DCO sign-off (`Signed-off-by: Oscar Mack Jr <oscar.mack.jr@gmail.com>`); Conventional Commit subjects (lowercase, feat/fix types).
- `make` is not installed on this host; run the underlying cargo commands; the gate must include `cargo fmt --all -- --check`.
- GSD workflow: do not edit outside a GSD command; never run `gsd-sdk` STATE/ROADMAP writers; do not edit `crates/` during a perturbation run.
- `.planning/` text: fork behaviour only; no advisory identifiers beyond the requirements.
- Changing the library public API (fallible `HostFilter` constructors) requires checking `bindings/c` and the sibling repos (`../nono-py`, `../nono-ts`) compile: grep found no `HostFilter`/`ProxyFilter` use there, but `RouteConfig` literals exist in nono-py.

## Sources

### Primary (HIGH confidence)
- Fork code reads, this session, with file:line evidence throughout (net_filter.rs, filter.rs, connect.rs, external.rs, reverse.rs, server.rs, config.rs, oauth2.rs, audit.rs, capability.rs, manifest_convert.rs, profile_runtime.rs, nono-wfp-service.rs, proxy_runtime.rs, proxy_command.rs, network_policy.rs, sandbox_prepare.rs, execution_runtime.rs, exec_strategy_windows/launch.rs, sandbox/windows.rs, trust/bundle.rs, trust/signing.rs, trust_refresh.rs, trust_cmd.rs, tools/sign-fixture).
- crates.io API (versions, MSRV `rust_version`, downloads, repository) for idna and sigstore-* (fetched 2026-10-15).
- sigstore-rust 0.8.0 and 0.15.0 crate sources and `CHANGELOG.md` (downloaded from static.crates.io into a scratch directory), including `verify.rs`, `bundle.rs`, `dsse.rs`, `tuf.rs`, `Cargo.toml` features.
- idna 1.1.0 source in the local cargo registry (`uts46.rs`, `lib.rs`) and a measured probe run.
- `cargo audit` (0.22.1) JSON runs on the current and the scratch lockfiles; `cargo update --dry-run`; `cargo tree -i`.
- Scratch-copy trial compile of the sigstore 0.15 bump (not committed; lives in the session scratchpad).
- `gh pr view` / `gh pr diff` for the referenced PR bodies and file lists (#1606, #1913, #1976, #1682, #1766, #1686, #1789, #1428, #1392, #1497, #1675, #1676, #1709, #1860) on nolabs-ai/nono.
- `.planning/phases/121-.../121-UPST13-DISPOSITION.md`, `122-CONTEXT.md`, `122-DISCUSSION-LOG.md`, `REQUIREMENTS.md`, UPST13 feature review ledger rows.

### Secondary (MEDIUM confidence)
- Changelog-derived behavioural claims about sigstore 0.12-0.15 verification (stated as changelog text; runtime effect on keyless bundles not measured).

### Tertiary (LOW confidence)
- None relied upon.

## Metadata

**Confidence breakdown:**
- Standard stack: HIGH - versions and features measured against the registry and a compiling scratch copy.
- Architecture (normalizer, split decision, seam): HIGH - recipe validated by a probe; call sites enumerated by grep.
- NETH-05 dispositions: MEDIUM-HIGH - symbol-level and behavioural reads; #1606 AppContainer arm is the weakest (A1).
- sigstore runtime behaviour: MEDIUM - API migration measured, verification-semantics change only cited.
- Pitfalls: HIGH for the ones with file:line proof; MEDIUM for Pitfall 4 (depends on deployment reality).

**Research date:** 2026-10-15
**Valid until:** 2026-10-22 for the sigstore/dependency numbers (fast-moving: 0.15.0 is two days old, advisory database changes daily); 30 days for the fork code readings (re-grep symbols before use, per the symbol-level lesson).
