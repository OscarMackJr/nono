# Phase 122: Network Filter + Credential-Route Hardening - Context

**Gathered:** 2026-10-15
**Status:** Ready for planning

<domain>
## Phase Boundary

This phase delivers the following:

- **Pre-DNS decisions.** The egress filter decides on a single, normalized form of the hostname before any DNS lookup. A disallowed or denied name never reaches `lookup_host` (NETH-01, NETH-02).
- **Port-qualified denies.** `host:port` deny entries are enforced, and they win under a wildcard allow (NETH-03).
- **Port-range validation.** An inverted or zero-end port range is rejected at build time on every platform. The WFP `FWP_MATCH_RANGE` emitter fails secure on such a range (NETH-04).
- **Proxy hardening set.** Upstream's proxy hardening is absorbed or adapted, with a disposition per PR (NETH-05).
- **Dependency refresh.** `cargo audit` is clean (NETH-06).
- **sigstore bump.** sigstore moves from 0.8 to 0.14, or to the newest version that keeps the attestation format (NETH-07).

Requirements are NETH-01..07 in `.planning/REQUIREMENTS.md`. Success criteria are in the Phase 122 block of `.planning/ROADMAP.md`.

Out of scope here: a confined child resolving names *itself*, through the system DNS service. NETH-01 covers only the proxy's own lookups (see Deferred).

</domain>

<decisions>
## Implementation Decisions

### Carried forward (already decided; do not re-ask)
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

### Name normalization and pre-DNS ordering (NETH-01, NETH-02)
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

### host:port deny syntax (NETH-03)
- **D-11:** Supported deny forms: exact `host:port`, `*.domain:port`, and bracketed IPv6 `[v6]:port`. Port ranges are NOT allowed in hostname entries; ranges stay in the localhost-port capability.
- **D-12:** `host:port` is accepted in **deny lists only** this phase. A `host:port` entry in an allow list is a **fatal load error**; it must not be silently treated as the bare host. Port-scoped allows are deferred.
- **D-13:** Precedence: **any matching deny wins.** A bare-host deny blocks every port. A `host:port` deny blocks that port only. Deny always beats allow, including a wildcard allow. There is no "most specific wins" rule.

### NETH-05 absorb set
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

### Port ranges (NETH-04)
- **D-19:** Build-time validation rejects `end == 0` and `end < start`, alongside the existing `start == 0`, at both sites in `crates/nono/src/capability.rs` (around `:1165` and `:1349`), on every platform.
  - The WFP emitter in `crates/nono-cli/src/bin/nono-wfp-service.rs` (`FWP_RANGE0` construction, around `:1527`-`:1585`) independently refuses an ill-formed range. This is defence in depth, for input that bypassed capability validation, such as IPC from an older client.
  - Its refusal fails the install rather than skipping the filter.
  - `start == end` (a single port) stays valid.

### Dependencies (NETH-06, NETH-07)
- **D-20:** **sigstore acceptance bar.** All of the following must hold; if any fails, fall back to the newest version that passes all of them:
  - (a) A committed golden bundle produced by the current 0.8 stack still verifies under the new version. This covers installed packs, signed overrides and attestations.
  - (b) Sign→verify round-trips under the new version.
  - (c) `../nono-py` rebuilds with `maturin build` and its tests pass.

  Record the chosen version and the reason.
- **D-21:** **`cargo audit` ignores require operator sign-off.** If an advisory has no fixed version, the plan stops and asks. It does not add an ignore entry itself. Each approved ignore is documented with the advisory id, why it is unreachable or unfixable, and a revisit trigger. NETH-06 names these targets: RUSTSEC-2026-0221 (event-listener), aws-lc-rs, rustls, h2 and quinn-proto.
- **D-22:** **Ordering.**
  - Plain advisory bumps (`cargo update` and targeted bumps) land first, so the rest of the phase is tested on current dependencies.
  - The sigstore bump is the **last plan and runs alone**, so a fallback or revert doesn't tangle with the filter work.

### Post-research operator resolutions (2026-10-16, after 122-RESEARCH.md)
- **D-23:** **#1497 is recorded as ALREADY SAFE, with characterization tests.**
  - The fork never adds credential-route upstreams to the allowlist, so a credential-only config is already allow-all.
  - D-16's hard error therefore applies to #1392 only. Do not port upstream's auto-add behaviour; it would widen the allowlist.
  - The #1497 characterization tests pass on the pre-change fork. They are an explicit, recorded exception to D-04's "RED first" rule.
- **D-24:** **D-09 is scoped to direct-resolution paths.**
  - On the external enterprise-proxy path (`external.rs`, which calls `check_host` only as a policy gate while the upstream proxy does the DNS), the check is name-only: normalize, deny list, and metadata check, all pre-DNS.
  - Deny on local resolution failure does not apply on that path, because internal corporate names may not resolve locally.
  - Every direct path keeps D-09.
- **D-25:** **NETH-06 "clean" means zero `cargo audit` vulnerabilities.**
  - The five remaining unmaintained-crate warnings are listed in the plan as known and out of scope. They are not blocking.
  - Remove the two existing `.cargo/audit.toml` ignores that the bumps make unnecessary.
  - D-21 still holds: no new ignore without operator sign-off.
- **D-26:** **NETH-05 per-PR dispositions are confirmed:**

  | PR | Disposition | Detail |
  |---|---|---|
  | #1913 | ALREADY PRESENT | Cite `oauth2.rs`; no code change. |
  | #1976 | ABSORB | Reuse the chunked-body decoder. |
  | #1682 | ABSORB | |
  | #1766 | SKIP | Conflicts with the fork's WR-12 standalone-proxy audit drain. |
  | #1686 | DEFER | The fork has no `run --extends` to match. |
  | #1606 | SKIP | MEDIUM confidence; record the evidence. |
  | #1392 | ABSORB | Upstream proxy + block-net is a hard error. |
  | #1428 | ABSORB, adapted | Limits live in `ProxyConfig`/profile, not a new `RouteConfig` field. |
  | #1789 | ADAPTED | Add the missing `verify_profile_packs` gate to `nono proxy` (`proxy_command::build_launch_options`) so unverified packs cannot contribute credential routes. No new `credential_providers`/`credential_routes` data model. |

  Each disposition is recorded with its evidence in a per-PR table.
- **D-27:** **sigstore target.**
  - Try 0.15.0 first (newest; MSRV 1.86 ≤ workspace 1.95). Fall back to 0.14.0, then older, under the D-20 bar. Record the result.
  - D-20(a) needs a golden bundle minted on the current 0.8 stack, committed in an earlier task of the sigstore plan before the bump. No such fixture exists today.

### Claude's Discretion
- The shape of the test seam for the recording resolver: trait injection, a resolver closure, or a cfg(test) hook. It must prove that `lookup_host` is not called for a denied or disallowed name.
- Error and audit message wording, within D-05/D-06/D-16 (name the class or entry, never a secret).
- Plan split and wave layout, subject to D-22 and the "same files" serialization with the proxy work.

</decisions>

<canonical_refs>
## Canonical References

**Downstream agents MUST read these before planning or implementing.**

### Scope and requirements
- `.planning/ROADMAP.md`: Phase 122 block (goal, success criteria 1-3).
- `.planning/REQUIREMENTS.md`: NETH-01..NETH-07.
- `.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md`: per-PR ledger rows (#1675, #1676, #1709, #1860, #1428, #1497, #1392, #1789, #1913, #1976, #1682/#1766, #1686, #1606), the risk table, the "Phase 122" proposal section, and **Section 7 resolutions** (idna approval, sigstore 0.8 correction).
- `.planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-UPST13-DISPOSITION.md`: the ABSORB dispositions for #1428, #1392 and #1497.

### Prior-phase decisions and evidence that constrain this phase
- `.planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-CONTEXT.md`: D-09/D-10 (perturbation proof, sequential runs), D-17 (fork-only wording), D-20/D-23 (pack trust).
- `.planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-REVIEW-FIX.md`: CR-01 (no `/` in url_path credentials) and WR-01 (template rules). D-15 must reuse these.
- `.planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-PERTURBATION-EVIDENCE.md`: the evidence format to follow.
- `proj/ADR-108-deny-domain-posture.md`: the deny-domain posture that host:port deny extends.

### Platform and process
- `.planning/templates/cross-target-verify-checklist.md`: the cross-target clippy runbook.
- `CLAUDE.md`: fail-secure, fatal security-config load failures, and the library/CLI boundary.

</canonical_refs>

<code_context>
## Existing Code Insights

### Reusable Assets
- `crates/nono-proxy/src/filter.rs` `ProxyFilter::check_host` (`:79`): already short-circuits metadata literals before DNS (`proxy_metadata_filter_result`), then calls `tokio::net::lookup_host` at `:94` before the allowlist check. This is the reordering site. `check_host_with_ips` (`:123`) is the no-DNS path.
- `crates/nono/src/net_filter.rs`: `HostFilter::new` / `new_strict` / `allow_all` / `with_denied_hosts` (`:136`-`:195`), and `check_host(host, resolved_ips)` at `:224`, which only lowercases at `:225` and takes no port. The link-local IP deny is around `:247`. The metadata hostnames are listed around `:97`-`:101`.
- `crates/nono-proxy/src/config.rs` `validate_no_proxy_entry` (`:177`) and `validate_no_proxy_host_pattern` (`:399`): must share the normalizer (D-07).
- `crates/nono-proxy/src/config/endpoint_regression.rs`: the 121 literal-verdict corpus pattern; a good template for a host-normalization corpus.

### Established Patterns
- Fail-closed load-time validation with route- and class-named errors that never include the secret: `credential.rs` `validate_substituted_url_path`, `config.rs` `validate_url_path_templates`.
- `CheckResult` returns resolved addresses only on allow, and callers must connect to `resolved_addrs`. This is the DNS-rebinding TOCTOU guard; keep it.
- WFP port ranges are a single `FWP_MATCH_RANGE` condition per range, never unrolled. There are existing tests near `nono-wfp-service.rs:2100`-`:2168`.

### Integration Points
- Proxy CONNECT and reverse-proxy paths call `ProxyFilter::check_host`; the reverse paths also run the 121 forward-path gate.
- The CLI flag and profile parsing of allow/deny domains in `crates/nono-cli` is where the fatal load errors of D-06 and D-12 surface.
- `crates/nono/src/trust/` (`bundle.rs`, `signing.rs`, `dsse.rs`, `policy.rs`) is the sigstore API surface for D-20.
- `crates/nono-cli/src/bin/nono-wfp-service.rs` is cfg-gated Windows code. Touching `capability.rs` and `net_filter.rs` (core, cross-platform) triggers the cross-target clippy gate (D-04).

</code_context>

<specifics>
## Specific Ideas

- The recording-resolver test must cover all of these, in both allowlist and allow-all modes:
  - a denied bare host;
  - its trailing-dot variant;
  - its punycode variant;
  - each metadata hostname and its variants;
  - an un-normalizable host.

  It asserts zero resolver calls for each.
- Release notes for v0.81.0 must collect:
  - the #1392 and #1497 hard errors;
  - the fatal load error for malformed entries and for `host:port` in an allow list;
  - deny on a resolution failure;
  - the CR-01 url_path `/` refusal from Phase 121.

</specifics>

<deferred>
## Deferred Ideas

- **Child-side DNS as an exfiltration channel.** A confined child triggering name resolution itself, through the system DNS Client service. Raised in quick `261015-v4e`, takeaway 7 (follow-up F7). It belongs in the Windows verification SPEC (a WS3 case or WS5) and the fail-direction contract, not here. NETH-01 covers only the proxy's own lookups.
- **Port-scoped allow entries** (`host:port` in allow lists): a new capability (D-12).
- **Port ranges in hostname deny entries** (D-11).

### Reviewed Todos (not folded)
- `20260611-msi-vcredist-prereq.md` and `20260611-poc-cert-broker-clean-host.md` matched on keywords only (clean / host). They are v3.5 host-gated distribution todos, unrelated to this phase.

</deferred>

---

*Phase: 122-network-filter-credential-route-hardening*
*Context gathered: 2026-10-15*
