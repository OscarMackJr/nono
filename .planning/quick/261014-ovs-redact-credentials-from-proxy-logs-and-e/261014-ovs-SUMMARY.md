---
phase: quick-261014-ovs
plan: 01
status: complete
requirements: [WR-02, IN-03]
commits:
  - 29826860 test(proxy): add failing wr02 log and error redaction regressions
  - 1624b169 fix(proxy): redact credentials from logs and errors
key-files:
  modified:
    - crates/nono-proxy/src/reverse.rs
    - crates/nono-proxy/src/oauth2.rs
    - crates/nono-proxy/src/server.rs
    - crates/nono-proxy/src/route.rs
---

# Quick 261014-ovs: redact credentials from proxy logs and errors

One helper (`RedactedTarget` / `strip_userinfo`, reverse.rs) now sits in front of
every sink that could carry a credential, phantom token, URL userinfo or token
endpoint body. Only message and format arguments changed; no branch or return
value changed. 12 `wr02_` tests; Cargo.toml untouched (custom ~60-line
`tracing::Subscriber` recorder, so no tracing-subscriber dependency).

## Sink enumeration (Task 1 Step 1)

| # | Sink | Status | Fix |
|---|------|--------|-----|
| 1 | reverse.rs `Forwarding to upstream` debug (static cred), incl. url_path/query_param real credential | LEAKS (real credential) | log method, service, userinfo-stripped route.upstream |
| 2 | reverse.rs SPIFFE / SPIFFE-assertion `Forwarding to upstream` debug | LEAKS (userinfo, client query) | same |
| 3 | reverse.rs `Reverse proxy: {method} {path}` debug (phantom in path/query) | LEAKS | RedactedTarget |
| 4 | reverse.rs UnknownService prefix (`/svc?api_key=..` becomes the prefix) -> server.rs:800 | LEAKS (not in plan) | RedactedTarget |
| 5 | endpoint denied / endpoint_policy denied / approve-fail-closed / forward_path_mismatch reasons -> warn! and audit `reason` (T-ovs-10) | LEAKS | RedactedTarget |
| 6 | audit `path` fields: log_reverse_proxy, 2x log_l7_request (reverse), log_l7_request (server forward-http) (IN-03) | LEAKS | RedactedTarget |
| 7 | parse_upstream_url: invalid URL / scheme / missing host | LEAKS (url_str carries real credential) | kind only |
| 8 | parse_request_line `malformed request line: {line}` | LEAKS | kind only |
| 9 | transform_url_path x2 `path '{}' does not match pattern` | LEAKS (phantom) | pattern only |
| 10 | oauth2 token_url errors (exchange_token x2, validate_token_url_scheme, exchange_jwt_assertion x2) | LEAKS (userinfo/query) | kind only; `https://` hint kept |
| 11 | oauth2 body_preview in 2 status-error sites -> warn! | LEAKS (token endpoint body) | status code only |
| 12 | server.rs parse_non_connect_target / rewrite_absolute_to_origin_form x6 (T-ovs-09) | LEAKS | kind only |
| 13 | server.rs route_diagnostics banner row, route.rs `Loading route` debug and `invalid upstream` error (T-ovs-07; not in plan) | LEAKS (config userinfo) | strip_userinfo |
| - | server.rs:157 proxy URL `http://nono:{token}@..` (T-ovs-11) | SAFE | only returned by `ProxyHandle::env_vars()`; ProxyHandle, ProxyState and ActiveProxyRuntime have no `Debug` derive; sole consumer proxy_runtime.rs:648 copies it into a Vec of env pairs |
| - | server.rs:800 `Connection handler error` | SAFE after fixes | prints only clean errors; exercised by wr02_forward_http test |
| - | credential.rs/route.rs/LoadedRoute/LoadedCredential Debug (T-ovs-08) | SAFE | existing redaction tests credential.rs:628, route.rs:884 |
| - | connect.rs, external.rs | SAFE (read) | CONNECT authority has no path/query; status lines are the external proxy's |
| - | capture.rs / reverse.rs OAuth capture warn/debug | SAFE | `&'static str` reasons only; capture.rs:248 redacts enclosing path |
| - | credential.rs/spiffe.rs/auth.rs/token.rs/filter.rs logs | SAFE (read) | names, socket paths, hosts, ids and fixed phrases only |
| - | url::ParseError Display | SAFE | proven input-free by test (wr02_parse_error_lacks_url) |

LEAKS: 13 groups, all fixed. SAFE: 7 groups.

## RED evidence

`ovs-red.txt` (not committed): cargo exit 101, 12 `^test .* FAILED`, 0 "could not
compile". Assertion failures, e.g. `Forwarding to upstream: GET
https://127.0.0.1:57570/botR3alS3cretCredentialValue/getMe` leaked into a tracing
event (the real credential), and `token endpoint returned HTTP 400:
{"error":..."SECRET-BODY"}`. Each capture test also asserts its capture is
non-empty and that the real credential reached the hermetic TLS upstream.

## Perturbations (fix reverted, run, restored with `git checkout --`)

| # | Class | Failing wr02_ test(s) |
|---|-------|----------------------|
| 1 | forwarding debug! prints upstream_url | wr02_log_capture_url_path, wr02_log_capture_query_param |
| 2 | audit/info path field unredacted | wr02_log_capture_query_param, wr02_log_capture_url_path |
| 3 | parse_upstream_url error echoes URL | wr02_parse_error_lacks_url |
| 4 | oauth2 token_url error echoes URL | wr02_oauth2_token_url_error_lacks_secret |
| 5 | transform_url_path error echoes path | wr02_parse_error_lacks_url, wr02_pattern_mismatch_error_lacks_phantom |
| 6 | server.rs forward-HTTP error echoes URL | wr02_forward_http_error_lacks_url_secret |
| extra | oauth2 body_preview | wr02_oauth2_error_body_not_logged |
| extra | audit reason unredacted | wr02_audit_reason_lacks_phantom |

Two first attempts (4 and 6) silently did not apply (formatter had moved the anchor
text, python assert fired); they were redone and the recorded results are from the
applied perturbations only.

## Gates

- `cargo test -p nono-sandbox-proxy`: lib 349 passed / 0 failed (12 wr02_), integration 4 + 6 passed, 0 doc tests.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: exit 0.
- `cargo fmt --all -- --check`: exit 0.
- Cross-target (linux/apple) clippy not run: no cfg-gated Unix code touched (proxy crate only).

## Deviations

- [Rule 2] Sinks not in plan, fixed with tests: UnknownService prefix (wr02_unknown_service_error_lacks_query) and route.rs/server.rs banner userinfo (wr02_route_upstream_userinfo_not_logged). route.rs added to modified files.
- Test-only: `spawn_hermetic_tls_upstream` made `pub(super)` for reuse; `validate_token_url_scheme` second arg renamed `_token_url` (now unused, signature kept for callers).
- The reverse proxy always dials TLS even for `http://` upstreams, so the capture harness reuses the hermetic TLS upstream instead of a plain listener.
- exchange_jwt_assertion error sites (needs a live Workload API) are fixed identically but not directly exercised; their message strings are the same as the tested exchange_token ones.
- No fix attempts exceeded the limit; no auth gates.

## Self-Check: PASSED
Both commits present in `git log`; SUMMARY and ovs-red.txt left uncommitted as instructed.
