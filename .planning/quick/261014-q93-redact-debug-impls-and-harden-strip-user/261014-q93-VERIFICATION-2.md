---
status: passed
verified_at: 0a6875a0
---
# 261014-q93 re-verification at HEAD b050c143 (code 0a6875a0)

- Tests: `cargo test -p nono-sandbox-proxy` lib 359 passed / 0 failed; `wr0ab_` 10 ran, all ok (incl. wr0ab_proxy_address_table).
- Fuzz-lite (scratch test, 55 inputs, removed, crates/ clean): redact_proxy_address leaks no password in the `?`/`#`/`\`/`/` class (all return `[invalid upstream]`); legit forms readable (`squid.corp:3128`, `http://proxy:3128`, `[::1]:3128`, `proxy.corp`).
  - addr "SECRET" survivors: `a:b@c:d@SECRET:1` -> `SECRET:1` (SECRET is the host after last `@`, by design); `u:SECRET%40corp:3128` -> printed as-is (no literal `@`, indistinguishable from a hostname; not userinfo). Neither is a new leak class.
  - strip_userinfo SECRET survivors: `http(s)://u:pa/SECRET@h`, `...u:pa\SECRET@h` -> WR-01 residual (unencoded `/` or `\` in a route-upstream password). `?`/`#` rows do not leak SECRET but print `u:pa?[redacted]` (user + partial password prefix) -> same WR-01 class. No NEW leak.
  - Scheme-less input to strip_userinfo -> `[invalid upstream]` (fail closed).
- Perturbation: delimiter set reverted to `['/', '\\']` -> `wr0ab_proxy_address_table` FAILED on `u:pa?SECRET@corp:3128` (got `corp:3128`, want `[invalid upstream]`). Restored via `git checkout -- crates/nono-proxy/src/redact.rs`; `git status --short crates/` empty.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` exit 0; `cargo fmt --all -- --check` exit 0.

WR-02 fix verified and regression-guarded. WR-01 remains the accepted residual.
