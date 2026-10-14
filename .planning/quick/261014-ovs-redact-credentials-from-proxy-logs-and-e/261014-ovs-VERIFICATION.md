---
status: passed
quick: 261014-ovs
verified: 2026-10-14
---

# Verification: 261014-ovs (redact credentials from proxy logs and errors)

- wr02_ tests: `cargo test -p nono-sandbox-proxy wr02_` exit 0, 12 passed / 0 failed.
- Independent sink re-grep (tracing macros + ProxyError format! sites in reverse/server/oauth2/route/credential/connect/external): no un-accounted interpolation of upstream_url, url_str, token_url, response body, session token or credential values. Remaining interpolations are host:port, route prefix, config patterns, io errors with socket addr, and static phrases.
- Perturbation (not in executor's six): reverted UnknownService prefix fix in reverse.rs; `wr02_unknown_service_error_lacks_query` FAILED with the secret in the tracing event; `git checkout -- crates/` restored, `git status --short crates/` empty.
- Control flow: `git diff df2dbe6b..HEAD -- crates/` (4 files: oauth2, reverse, route, server): removed lines are only message/format args, log/audit field values (path, UnknownService prefix), removed body_preview, the spawn_hermetic_tls_upstream visibility change, and the renamed unused param. No branch/return changes seen.
- Notes (non-blocking): exchange_jwt_assertion error sites are not directly exercised (same strings as tested ones). Cross-target clippy not run (proxy-only, no cfg-gated code).
