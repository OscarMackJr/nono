---
phase: 122-network-filter-credential-route-hardening
plan: 03
subsystem: nono core net_filter
tags: [NETH-01, NETH-02, idna, host-normalization, fail-secure]
requires: ["122-02"]
provides: ["normalize_host + NormalizedHost + HostClass", "single CLOUD_METADATA_HOSTS", "HostFilter::check_name (pre-DNS) / check_resolved (post-DNS)"]
key-files:
  modified: [crates/nono/src/net_filter.rs, crates/nono/Cargo.toml, Cargo.lock, .planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md]
metrics:
  completed: 2026-10-16
---

# Phase 122 Plan 03: shared host normalizer and pre/post-DNS split Summary

`crates/nono` now owns the single hostname normalizer (`normalize_host`, UTS-46 via `idna` 1.1 with `AsciiDenyList::URL`, one trailing dot stripped after IDNA, numeric-IPv4 resolution through `url::Host::parse`, `[v6]` literals, 253-byte cap). `HostFilter` splits into `check_name` (deny list, metadata, strict/allowlist; no IPs, no I/O; applies in allow-all mode too) and `check_resolved` (link-local plus metadata IPs); `check_host(host, ips)` is their composition and forwards the CANONICAL name. An un-normalizable host is denied via a new `FilterResult::DenyMalformed { class }` whose reason carries only the class label. `CLOUD_METADATA_HOSTS` is the one exported list (union incl. `fd00:ec2::254`).

## Commits

| Task | Commit | Note |
| ---- | ------ | ---- |
| 1 RED corpus + stubs + idna dep | 7cc31788 | 8 of 41 tests red on assertion; original 30 green |
| 2 Implementation | 2943e2cf | 41/41 green |
| 3a Gap-closing class-pin tests | f7268e38 | see deviations |
| 3b Evidence rows | docs commit following the gap commit | 13 rows + gap record |

## Gates

- `cargo test -p nono-sandbox --lib net_filter`: 42 passed (>= 40); full `-p nono-sandbox --lib`: 884 passed.
- `cargo test -p nono-sandbox-proxy --lib`: 418 passed (proxy untouched, still green with the new core filter).
- `cargo fmt --all -- --check`: ok. `cargo build --workspace --all-targets`: ok.
- `cross clippy` x86_64-unknown-linux-gnu: exit 0. `cargo-zigbuild clippy` x86_64-apple-darwin (SDKROOT unset): exit 0.
- Perturbation rows 1-13 each red then restored; `git status --porcelain crates/` empty.

## Decisions Made

- Configured allow/deny entries are normalized with the same function at construction; an entry that cannot be normalized is kept lowercased (it can never match a normalized host). It is deliberately NOT dropped, because dropping an allowlist entry could turn a non-empty list into allow-all. Interim state until plan 05: a malformed deny/allow entry is not an error, but it also cannot match, and any host that would equal it is itself un-normalizable and denied. The plan's "dropped (fail-open)" window therefore does not materialise in this implementation; plan 05's fallible `try_*` constructors still need to surface it as an error.
- `*foo` (star without dot) entries keep legacy lowercase-suffix handling (plan 05 owns them); pinned by `star_without_dot_entry_behaviour_unchanged_here`.
- Metadata comparison is by `IpAddr` for IP entries (IPv4-mapped IPv6 collapses to IPv4) and by canonical string for names, so `0xa9fea9fe`, `2852039166`, `169.254.169.254.` and `[fd00:ec2::254]` all deny.
- Ordering change in `check_host`: a host not on the allowlist whose resolved IP is link-local now returns `DenyNotAllowed` (name check first) instead of `DenyLinkLocal`. Both deny; no existing test depended on it.

## Deviations from Plan

**1. [Rule 2 - suite gap] Perturbation row 1 turned nothing red.** `idna` with the URL deny list already rejects NUL, space, tab, DEL, C1, nbsp, U+3000, U+2028, so the explicit control/whitespace pre-check is not behaviourally distinguishable except by its class label. Closed in f7268e38 (committed alone) with `normalize_host_reject_classes_are_literal` pinning `Empty`/`ControlChar`/`EmptyLabel`/`InvalidIdna`/`Malformed`/`TooLong` per input, then the row was redone (red). Residual: the pre-check is defense in depth over `idna`, kept for a stable audit class.

**2. Row 5 first scratch edit did not compile** (type annotation in my scratch edit); fixed the scratch edit and redone. No product change.

**3. `domain_to_ascii` appears once in net_filter.rs**, in a test (`normalize_host_literal_punycode_equals_idna_output`) that checks the literal punycode against real `idna` output, as the plan required; production code does not use it.

## Known Stubs

None (the Task 1 stubs were replaced in Task 2).

## Threat Flags

None. The only new trust-boundary surface (un-normalizable host string) is handled by D-05 deny.

## Self-Check: PASSED
