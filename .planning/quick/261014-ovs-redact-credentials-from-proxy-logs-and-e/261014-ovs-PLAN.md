---
phase: quick-261014-ovs
plan: 01
type: execute
wave: 1
depends_on: []
files_modified:
  - crates/nono-proxy/src/reverse.rs
  - crates/nono-proxy/src/oauth2.rs
  - crates/nono-proxy/src/server.rs
  - crates/nono-proxy/Cargo.toml
autonomous: true
requirements: [WR-02, IN-03]
must_haves:
  truths:
    - "No tracing event at any level contains the injected credential, transformed path/URL, post-injection query, or OAuth token-endpoint body"
    - "No tracing event or ProxyError Display contains the phantom session token (raw or percent-encoded) or URL userinfo"
    - "Parse/validation failures of credentialed URLs name only the error kind"
    - "Redaction changes no control flow (format-string arguments only; no new allow path)"
  artifacts:
    - path: "crates/nono-proxy/src/reverse.rs"
      provides: "RedactedTarget helper + wr02_ tests"
      contains: "wr02_"
    - path: "crates/nono-proxy/src/oauth2.rs"
      provides: "kind-only token_url errors, status-only body handling, wr02_ tests"
      contains: "wr02_"
  key_links:
    - from: "every sink in the LEAKS table"
      to: "RedactedTarget / kind-only message"
      via: "Display in format args"
      pattern: "RedactedTarget"
---

<objective>
Fix WR-02 / IN-03 (261014-mrh-REVIEW.md): proxy writes injected credentials and
phantom tokens into logs and error strings. Plan by CLASS: enumerate every sink
(Task 1 Step 1), route through one helper, prove each class red then green, and
prove each class bites via per-class perturbation.
Output: helper, fixed sinks, `wr02_` tests, SUMMARY with LEAKS/SAFE table.
</objective>

<execution_context>
@$HOME/.claude/get-shit-done/workflows/execute-plan.md
@$HOME/.claude/get-shit-done/templates/summary.md
</execution_context>

<context>
@CLAUDE.md
@.planning/quick/261014-mrh-proxy-forwarded-path-equality-gate-wr-01/261014-mrh-REVIEW.md
@crates/nono-proxy/src/reverse.rs
@crates/nono-proxy/src/oauth2.rs
</context>

<threat_model>
## Trust Boundaries
| Boundary | Description |
|----------|-------------|
| proxy -> log sinks / client-visible errors | real credential, phantom token, token-endpoint bodies must not cross |

## STRIDE Threat Register
| Threat ID | Category | Component | Disposition | Mitigation Plan |
|-----------|----------|-----------|-------------|-----------------|
| T-ovs-01 | I | reverse.rs forwarding debug! ~351, ~636, ~962 | mitigate | log method + service + userinfo-stripped route.upstream only |
| T-ovs-02 | I | parse_upstream_url errors ~1424/1428/1436 | mitigate | kind-only strings |
| T-ovs-03 | I | pre-transform path in logs/audit: ~103, ~122, ~162, ~190, ~1402, audit path fields (IN-03) | mitigate | RedactedTarget |
| T-ovs-04 | I | error strings carrying request line/path/pattern: reverse.rs ~1225, ~3598, ~3710, ~3720, ~3742, ~3762; surfaced by server.rs:800 `debug!("Connection handler error: {}", e)` | mitigate | RedactedTarget or drop path; server.rs sink stays but receives clean errors |
| T-ovs-05 | I | oauth2.rs token_url errors ~220, ~228, ~318 (validate_token_url_scheme), ~632, ~641 | mitigate | kind-only, keep substring `https://` that existing tests assert |
| T-ovs-06 | I | oauth2.rs body_preview ~288-291, ~694-697 -> OAuth2Exchange -> warn! ~200/~590 | mitigate | status code only; drop/hard-redact body |
| T-ovs-07 | I | route.upstream may contain userinfo (config does not reject) | mitigate | helper strips userinfo; all logs use stripped form |
| T-ovs-09 | I | server.rs forward-HTTP errors echo client URL/request line: ~833, ~835, ~838, ~903, ~906, ~911 (`malformed request line: {line}`, `invalid URL in request: {url}: {e}`, `no host in URL: {url}`) -> server.rs:800 debug sink; client URLs commonly carry API keys in query/userinfo | mitigate | kind-only messages, or URL passed through a helper that drops userinfo + query (orchestrator-added after checker iteration 2) |
| T-ovs-10 | I | audit `reason` stored verbatim (audit.rs:253) and info!-logged (audit.rs:207-214); reasons built at reverse.rs ~124, ~1402 | mitigate | redact at the source via RedactedTarget; test asserts drained NetworkAuditEvent.reason lacks the phantom for a url_path endpoint-denied request |
| T-ovs-11 | I | server.rs:157 builds `http://nono:{token}@127.0.0.1:{port}`; server.rs:131 summary; server.rs:1020/1493 compare session_token | accept-if-verified | Step 1 must confirm with evidence that the proxy URL is only exported as a child env var and never logged/{:?}-formatted; record SAFE in the LEAKS/SAFE table, else move to mitigate |
| T-ovs-08 | I | #[derive(Debug)]/{:?} on secret structs credential.rs:23,94,148; route.rs:149 | accept | existing redaction tests credential.rs:628, route.rs:884 are the SAFE evidence; cite in table |
</threat_model>

<tasks>

<task type="auto" tdd="true">
  <name>Task 1: Enumerate sink class; write failing wr02_ tests (red)</name>
  <files>crates/nono-proxy/src/reverse.rs, crates/nono-proxy/src/oauth2.rs, crates/nono-proxy/Cargo.toml</files>
  <behavior>
    - wr02_redacted_target_*: exact rule below; cases (RULE ADDITIONS: if the session token is empty, skip phantom redaction entirely — query is still redacted; percent-decoding is lossy and never panics): raw phantom segment, percent-encoded phantom (mixed case), query values, no-secret unchanged, empty path, upstream userinfo stripped.
    - wr02_log_capture_url_path / wr02_log_capture_query_param: full handler request under TRACE capture; real credential, transformed path, phantom absent from all events and from returned error/response; capture asserted NON-EMPTY.
    - wr02_pattern_mismatch_error_lacks_phantom: url_path request whose path does not match the pattern -> phantom absent from captured events AND error Display (covers ~1225/~37xx and server.rs:800 flow).
    - wr02_forward_http_error_lacks_url_secret (T-ovs-09): drive the server.rs forward-HTTP parse paths with `http://user:SECRET@host:badport/p?k=SECRET`, a malformed request line containing SECRET, and a host-less URL with SECRET in the query -> captured events non-empty and none contains SECRET; the returned error Display lacks SECRET.
    - wr02_audit_reason_lacks_phantom (T-ovs-10): url_path endpoint-denied request -> drained NetworkAuditEvent.reason does not contain the phantom (raw or percent-encoded).
    - wr02_redacted_target_edge_cases: EMPTY session token -> phantom redaction is SKIPPED (path unchanged, query still `?[redacted]`, no panic, no text inserted between characters); `prefix<phantom>suffix` segment -> whole segment `[phantom]`; invalid UTF-8 / malformed `%` sequences (`%`, `%G1`, `%FF%FE`) -> no panic (lossy decode).
    - wr02_parse_error_lacks_url: parse_upstream_url on `https://user:SECRET@host:notaport/p?key=SECRET`, unsupported scheme, missing host -> Display lacks SECRET; plus a test that url::ParseError Display is input-free.
    - wr02_oauth2_token_url_error_lacks_secret: `https://user:SECRET@host:badport/?k=SECRET` and non-loopback http URL with userinfo (hits validate_token_url_scheme ~318) -> Display lacks SECRET, still contains `https://`.
    - wr02_oauth2_error_body_not_logged: mock 400 token endpoint body containing SECRET -> returned error and captured warn! lack SECRET (status code present).
  </behavior>
  <action>
Step 1 (enumeration; record as LEAKS/SAFE table in SUMMARY): grep all tracing
macros and `format!` into ProxyError/NonoError across crates/nono-proxy/src, and
nono-cli formatting of ProxyError. Include the T-ovs-01..08 sites, server.rs:800,
and the Debug-impl audit (T-ovs-08, citing the existing redaction tests). Mark
phantom-pattern warns ~3618-3660 (names only), connect.rs, external.rs SAFE only
after reading them. Confirm url::ParseError Display is input-free (url 2.5.8
parser.rs:64-71 fixed phrases) via a test, not assertion alone.

RedactedTarget rule (exact): `RedactedTarget { upstream, path, phantom }`
Display = userinfo-stripped `upstream` + path where any path segment whose
percent-decoded form contains the phantom token (case-insensitive compare on
decoded form; also literal raw match) is replaced by `[phantom]`, and any query
becomes `?[redacted]`. The handler passes `ctx.session_token` (needed at line
103, before route lookup). Transformed path/final URL are never passed to any
sink.

Step 2: write the tests above; run them and save the failing output to
`.planning/quick/261014-ovs-redact-credentials-from-proxy-logs-and-e/ovs-red.txt`
(cargo exit non-zero, >=1 wr02 FAILED; compile-only failures do not count: add
the minimal helper signature stub or test-local fixtures so failures are
assertion failures). Capture strategy: current-thread runtime
(`#[tokio::test]` default flavor) with `tracing::subscriber::set_default` guard,
subscriber recording formatted event fields at TRACE; if an oauth2 test needs
TokenCache::new (uses block_on), use instead one global test dispatcher that
filters events by a per-test marker. Check dev-deps first: use
tracing-subscriber only if already resolved in the lockfile (test-only, justify
in SUMMARY); otherwise a minimal custom `tracing::Subscriber`. Every capture
test asserts captured events are non-empty. Reuse the live-dispatch fixture near
`capture_egress_resolution_reaches_upstream_on_live_dispatch_path`.
  </action>
  <verify>
    <automated>bash -c 'cd C:/Users/OMack/Nono; cargo test -p nono-sandbox-proxy wr02_ -- --list > /tmp/ovs_list.txt 2>&1; test "$(grep -c ": test$" /tmp/ovs_list.txt)" -ge 9 || exit 1; if cargo test -p nono-sandbox-proxy wr02_ > .planning/quick/261014-ovs-redact-credentials-from-proxy-logs-and-e/ovs-red.txt 2>&1; then echo "expected RED"; exit 1; fi; ! grep -q "could not compile" .planning/quick/261014-ovs-redact-credentials-from-proxy-logs-and-e/ovs-red.txt || exit 1; test "$(grep -c "^test .* FAILED" .planning/quick/261014-ovs-redact-credentials-from-proxy-logs-and-e/ovs-red.txt)" -ge 1 || exit 1; echo TASK1_OK'</automated>
  </verify>
  <done>>=6 wr02_ tests exist; red run recorded in ovs-red.txt with assertion failures; enumeration table drafted.</done>
</task>

<task type="auto" tdd="true">
  <name>Task 2: RedactedTarget + fix every LEAKS sink (green) + per-class perturbation</name>
  <files>crates/nono-proxy/src/reverse.rs, crates/nono-proxy/src/oauth2.rs</files>
  <action>
Implement RedactedTarget per the exact rule. Forwarding debug! sites (~351,
~636, ~962) log method, service and stripped route.upstream only. Line 103 and
deny/audit/warn sites (~122, ~162, ~190, ~1402, audit path fields) use the
helper (IN-03). Rewrite parse_upstream_url errors to kind-only ("invalid
upstream URL: {e}" with url::ParseError, "unsupported URL scheme", "missing
host in URL"). Error strings at ~1225, ~3598, ~3710, ~3720, ~3742, ~3762: use
RedactedTarget or drop the path/pattern/replacement interpolation. oauth2.rs
~220, ~228, ~318, ~632, ~641: kind-only, preserving `https://` substring that
existing tests assert; ~288-291 and ~694-697: report HTTP status only, delete
body_preview. No branch or return value changes. All wr02_ and existing tests
go green. Perturbation, one per class, each recorded in SUMMARY as a named
failing wr02_ test then restored: (1) url_path forwarding debug! reverted,
(2) query_param forwarding debug! reverted, (3) parse_upstream_url error
reverted, (4) oauth2 token_url error reverted, (5) one ~37xx error string
reverted (also oauth2 body_preview if cheap). Do not touch cfg-gated Unix code.
  </action>
  <verify>
    <automated>bash -c 'set -e; cd C:/Users/OMack/Nono; cargo test -p nono-sandbox-proxy; cargo test -p nono-sandbox-proxy wr02_ -- --list > /tmp/ovs_list2.txt 2>&1; test "$(grep -c ": test$" /tmp/ovs_list2.txt)" -ge 9; cargo test -p nono-sandbox-proxy wr02_ > /tmp/ovs_green.txt 2>&1; grep -qE "test result: ok\. [1-9][0-9]* passed" /tmp/ovs_green.txt; ! grep -qE "test result: FAILED" /tmp/ovs_green.txt; echo TASK2_OK'</automated>
  </verify>
  <done>Crate tests pass; six perturbations (url_path, query_param, parse error, oauth2, request-line/pattern error strings, server.rs forward-HTTP errors) each fail a named wr02_ test; no sink formats a secret-bearing string.</done>
</task>

<task type="auto">
  <name>Task 3: Gates, CLI check, SUMMARY, commit</name>
  <files>.planning/quick/261014-ovs-redact-credentials-from-proxy-logs-and-e/261014-ovs-SUMMARY.md</files>
  <action>
Run clippy (workspace, all-targets, -D warnings -D clippy::unwrap_used) and
fmt check; fix findings (no unwrap/expect outside tests). Confirm nono-cli does
not re-expose ProxyError content. Write SUMMARY: LEAKS/SAFE table, ovs-red.txt
reference, green run, perturbation results. Commit lowercase conventional
(`fix(proxy): redact credentials from logs and errors`) with
`Signed-off-by: Oscar Mack Jr <oscar.mack.jr@gmail.com>` and
`Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`. No push. Do not
mention upstream repositories.
  </action>
  <verify>
    <automated>bash -c 'set -e; cd C:/Users/OMack/Nono; cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used; cargo fmt --all -- --check; echo TASK3_OK'</automated>
  </verify>
  <done>Gates green, SUMMARY written, committed.</done>
</task>

</tasks>

<verification>
cargo test -p nono-sandbox-proxy, clippy, fmt exit 0; >=6 wr02_ tests; ovs-red.txt shows red-first.
</verification>

<success_criteria>
Credential, phantom (raw/encoded), userinfo, and token-endpoint bodies provably absent from captured events and error Displays; each class perturbation bites; behavior unchanged.
</success_criteria>

<output>
.planning/quick/261014-ovs-redact-credentials-from-proxy-logs-and-e/261014-ovs-SUMMARY.md
</output>
