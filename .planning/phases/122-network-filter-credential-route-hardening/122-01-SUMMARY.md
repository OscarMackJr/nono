---
phase: 122-network-filter-credential-route-hardening
plan: 01
subsystem: dependencies
tags: [cargo-audit, rustls, quinn-proto, NETH-06]
requires: []
provides: ["cargo audit exit 0 with zero vulnerabilities"]
affects: [Cargo.lock, .cargo/audit.toml]
key-files:
  modified: [Cargo.lock, .cargo/audit.toml]
decisions:
  - "Operator approved two new transitive crates at the T-122-01-SC gate: pkg-config 0.3.34 (build dep of aws-lc-sys 0.46.0) and rand_pcg 0.10.2 (dep of quinn-proto 0.11.19); both from crates.io registry"
metrics:
  completed: 2026-10-16
---

# Phase 122 Plan 01: Dependency refresh for NETH-06 Summary

Targeted lockfile bumps take `cargo audit` from 9 vulnerabilities to 0, and the two stale audit ignores are removed.

## Tasks

| Task | Commit | Result |
| ---- | ------ | ------ |
| 1 Targeted bumps + ignore removal | 9104f5eb | audit exit 0; 5 known unmaintained warnings remain |
| 2 Build/test/cross-target proof | (verification only, no file change) | see gates |

Bumps: rustls 0.23.39 to 0.23.46, rustls-webpki 0.103.13 to 0.103.15, aws-lc-rs 1.17.0 to 1.18.2, aws-lc-sys 0.41.0 to 0.46.0, quinn-proto 0.11.15 to 0.11.19, event-listener 5.4.1 to 5.4.2, chacha20 0.10.0 to 0.10.2, anyhow 1.0.102 to 1.0.104, h2 0.4.19 to 0.4.20.

## Package-legitimacy gate (T-122-01-SC)

The first run halted because the lock diff added two crate names. The user approved both. Provenance (checked by the orchestrator): pkg-config 0.3.34 is a build dependency of aws-lc-sys 0.46.0; rand_pcg 0.10.2 is a dependency of quinn-proto 0.11.19. Both come from the crates.io registry. No Cargo.toml edits.

## Gates

- `cargo audit`: exit 0, 0 vulnerabilities, 5 allowed warnings (async-std, fxhash, paste, rustls-pemfile, unsafe-libyaml; D-25 known/out of scope).
- `cargo fmt --all -- --check`: exit 0.
- `cargo build --workspace --all-targets`: exit 0 (pre-existing bin warnings only).
- `cargo test -p nono-sandbox --lib net_filter`: 30 passed.
- `cargo test -p nono-sandbox-proxy --lib`: 418 passed.
- `cargo test -p nono-sandbox-proxy --test spiffe_integration`: 6 passed.
- `cargo test -p nono-sandbox-cli --bin nono proxy_runtime::`: 31 passed.
- Cross clippy `cross` x86_64-unknown-linux-gnu: exit 0. `cargo-zigbuild` x86_64-apple-darwin: exit 0.

## Deviations from Plan

None in code. The plan's stop-on-new-crate gate fired and was resolved by operator approval.
