---
status: passed
verified: 2026-10-14
score: 5/5
---

# Quick 261014-q93 Verification

1. Tests (run by verifier): `cargo test -p nono-sandbox-proxy wr0ab_` gave 10 passed, exit 0. `wr02_` gave 12 passed.
2. Debug sweep of `crates/nono-proxy/src`:
   - Manual redacting Debug impls cover RouteConfig, LoadedRoute, OAuth2Config, OAuth2ExchangeConfig, SpiffeAssertionTokenCache, SpiffeAssertionRoute and ExternalProxyConfig.
   - Their containers (ProxyConfig, RouteStore, CredentialStore) derive Debug, but their URL-bearing fields all use the redacting impls.
   - ExternalProxyAuth holds only a keyring account name and scheme.
   - Every `.field("upstream"|"token_url"|"address")` goes through RedactedUrl or redact_proxy_address.
   - The pretty `{:#?}` form is covered by a test in redact.rs.
3. Perturbation, not one the executor did: I made `RedactedUrl`'s Debug write the raw string. 6 of 10 wr0ab_ tests failed (RouteConfig, LoadedRoute, OAuth2Config, OAuth2ExchangeConfig, spiffe route/cache, malformed upstream). I then ran `git checkout -- crates/` and `git status --short crates/` was empty.
4. Fuzz-lite: I fed 39 adversarial inputs to `redact_proxy_address` and `strip_userinfo` using a scratch test, since reverted. The inputs put SECRET in userinfo, path, query, fragment, an IPv6 authority, multiple `@`, backslash and percent-encoded positions.
   - No leak of userinfo or query/fragment SECRET outside the documented residual.
   - `redact_proxy_address`: any `@` after the first `/` or backslash returns `[invalid upstream]`.
   - `strip_userinfo`: scheme-less, bad-scheme and empty-authority input returns `[invalid upstream]`.
   - Remaining prints are the documented residual (password containing an unencoded `/` or `\`, as in `http://u:S/ECRET@h`), or SECRET sitting in a host or port position, which is not userinfo.
5. Diff `55867240..HEAD`:
   - Only 9 files in `crates/nono-proxy/src` changed. `crates/nono-cli` is unchanged.
   - The `reverse.rs` module move to `redact.rs` is verbatim apart from the intended fail-closed checks.
   - The only other changes are Debug/format arguments, the factored-out Debug bodies, and the unused `_token_url` parameter removed from `validate_token_url_scheme` (all callers and tests updated).
   - I found no control-flow change.

## Gaps
None.

## Noted residual (accepted, documented)
`strip_userinfo` can still print part of a password that contains an unencoded `/ ? # \`. It cannot tell such a password from a path.
