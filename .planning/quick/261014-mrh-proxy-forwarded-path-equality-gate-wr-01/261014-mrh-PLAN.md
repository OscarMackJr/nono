---
phase: quick-261014-mrh
plan: 01
type: execute
wave: 1
depends_on: []
files_modified:
  - crates/nono-proxy/src/config.rs
  - crates/nono-proxy/src/reverse.rs
autonomous: true
requirements: [WR-01, IN-04]
must_haves:
  truths:
    - "The path put on the wire to the origin, minus the route base path, normalizes (via the MATCHER's normalize_path) to exactly what the policy evaluated; any mismatch yields 403 and the origin is never contacted."
    - "`/svc/v1/secrets//../public/x` (matcher pops a real segment, url crate pops the empty one) is blocked end-to-end; the CURRENT code is first proven to allow it (red)."
    - "With the `#` checks in path_is_ambiguous reverted, `/svc/v1/secrets#/../public/x` is STILL blocked by the gate alone; with the new `//`+`..` ambiguity rule removed, the `//..` exploit is STILL blocked by the gate alone."
    - "path_is_ambiguous also rejects an interior empty segment combined with any `..` segment (`/a//../b`), while `/a//b` and `/v1/public/x/` stay allowed."
    - "Legitimate traffic still passes: %20/%69, query strings, trailing slash, root, base-path upstreams, url_path/query_param transforms, routes with no endpoint constraint."
    - "Every non-comment production parse_upstream_url call is inside one gated wrapper; any new Url::parse file in nono-proxy outside an allowlist fails a structural test."
    - "ghsa_8r33_gate_clean_path_reaches_origin no longer relies on a fixed 150 ms sleep."
  artifacts:
    - path: "crates/nono-proxy/src/config.rs"
      provides: "pub(crate) normalize_path, #[must_use] forward_path_matches_policy, extended path_is_ambiguous"
    - path: "crates/nono-proxy/src/reverse.rs"
      provides: "resolve_upstream_target wrapper, deny_forward_path_mismatch, wr01_ tests"
  key_links:
    - from: "handle_reverse_proxy / handle_spiffe_route / handle_spiffe_assertion_credential"
      to: "resolve_upstream_target"
      via: "replaces direct parse_upstream_url call, before check_host and any credential mint"
      pattern: "resolve_upstream_target\\("
    - from: "resolve_upstream_target"
      to: "forward_path_matches_policy"
      via: "compares normalize_path(wire minus base) with normalize_path(request_path)"
      pattern: "forward_path_matches_policy\\("
---

<objective>
WR-01 (261014-lgu review) plus IN-04. Class-level defense in depth: after the url crate parses the upstream URL, require that what goes on the wire equals what the MATCHER evaluated, so the matcher normalizer and url::Url can never disagree silently. Fail closed with 403, audit reason label `endpoint_policy.forward_path_mismatch`.

Live finding folded in: `resolve_dot_segments` skips empty segments so `..` pops a real segment, whereas the url crate keeps empty segments and `..` pops the empty one. Rule `/v1/public/**` therefore allows `/v1/secrets//../public/x` (matcher sees `/v1/public/x`, wire is `/v1/secrets/public/x`) while direct `/v1/secrets/public/x` is denied. Fixed both at the source (ambiguity rule) and by the gate.

DISCLOSURE: commit messages/comments describe only this fork's behavior. Do NOT state or imply that upstream nolabs-ai/nono is affected by the `#` or `//` issues. No pushes. Out of scope: WR-02, IN-03.
</objective>

<context>
@CLAUDE.md
@.planning/quick/261014-lgu-fix-ghsa-8r33-proxy-endpoint-path-normal/261014-lgu-REVIEW.md
@.planning/quick/261014-lgu-fix-ghsa-8r33-proxy-endpoint-path-normal/261014-lgu-SUMMARY.md
@crates/nono-proxy/src/config.rs (normalize_path / resolve_dot_segments / path_is_ambiguous ~1398-1492)
@crates/nono-proxy/src/reverse.rs (sites ~346-353, ~628-634, ~944-954; parse_upstream_url ~1351; transform ~329-342; ghsa_8r33_ harness ~4333+)

Package names: nono-sandbox-proxy / nono-sandbox-cli (NOT -p nono-proxy).
Site enumeration (executor re-greps in Task 1 step 1):
- reverse.rs handle_reverse_proxy (~353): GATE (URL = route.upstream + transformed_path).
- reverse.rs handle_spiffe_route (~634) and handle_spiffe_assertion_credential (~954): GATE. Dispatched at ~222/235 AFTER endpoint policy evaluation, so SPIFFE routes are subject to policy; they forward route/spiffe_assertion upstream + upstream_path unchanged.
- server.rs rewrite_absolute_to_origin_form / parse_non_connect_target (~834, ~910): N/A, plain forward proxy, no endpoint policy exists there (grep-confirmed), only host filter; CONNECT carries no path.
- oauth2.rs (219, 631), route.rs 419, nono-cli / nono Url::parse sites: N/A (operator-config URLs, no client path). pool.rs builds no path.
</context>

<tasks>

<task type="auto" tdd="true">
  <name>Task 1: RED tests (incl. live `//..` bypass proof), then matcher-referenced gate + gated wrapper</name>
  <files>crates/nono-proxy/src/config.rs, crates/nono-proxy/src/reverse.rs</files>
  <behavior>
    - e2e (reuse ghsa_8r33_drive; Legacy and Policy gates; also new GhsaGate::None no-constraint variant for benign cases): `/svc/v1/secrets//../public/x` (allow `/v1/public/**`) must be 403 with origin NOT accepted. Also append this path to the existing ghsa_8r33_gate_denies_exploit_paths_and_never_forwards list. RED proof: before any code change this test FAILS because the origin accepts (record the output).
    - e2e: `/svc/v1/secrets#/../public/x` blocked; benign `%20` + query on a GhsaGate::None route reaches origin.
    - unit forward_path_matches_policy(route_upstream, request_path, wire_path): TRUE for `/v1/a%20b` vs wire `/v1/a%20b`; raw space vs wire `%20`; `%69` vs `i`; raw `"`/`{` vs url-encoded wire; query strings (compared nowhere); trailing slash; root `/` with bases "" and `/api`; `/a//b` both sides; literal in-root `/./`; `%FF`; base `http://h/api/` + `/v1/x`. FALSE for: wire truncated at `#` (`/v1/secrets` vs request `/v1/secrets#/../public/x`); `//..` (request `/v1/secrets//../public/x` vs wire `/v1/secrets/public/x`); tab or `\` in request_path; wrong segment; wire not under base (component boundary: `/apix/..` vs base `/api` => false). W5: empty request_path canonicalizes to `/` (equals wire `/` or base-only wire).
    - W1 pin: unit test that normalize_path / the gate do NOT truncate at `#` (normalize_path("/a#/../b") == "/b"), since the gate relies on seeing the pre-parse `#`.
    - W2 url_path inject mode: expected side is the post-transform string. Unit tests: credential containing `;` or `%41` passes; containing `?` passes (both sides split at first `?`); containing `#` is a documented FAIL-CLOSED limitation (403) — assert false. No credential ever appears in a deny reason.
    - source ambiguity rule (MOVED HERE from Task 2 by orchestrator after checker iteration 2 — it must land before the differential, otherwise differential (a) fails on `//`+`..` shapes that the gate correctly rejects). Unit tests, all named with prefix `wr01_ambiguous_` so the `wr01_` filter selects them: ambiguous: `/v1/secrets//../public/x`, `/v1/public//../../admin`, `/a//../b`, `/a/b//..`; NOT ambiguous: `/a//b`, `/v1/public/x/`, `/a/../b` (pre-existing behavior unchanged), `/a//b?x=/../`.
    - differential (against the MATCHER and the url crate): enumerate every path of 1-4 segments from {"", ".", "..", "a", "b%20c", "c d", "%69", "x#y"} joined by `/` (leading `/`, optional trailing `?q`, include `//` and trailing `/` shapes) with bases "" and "/api". Build wire via parse_upstream_url(base_url + path). Assert: (a) for every case with !path_is_ambiguous (WITH the source ambiguity rule above in place), the gate is TRUE (never false-denies); (b) INDEPENDENT oracle (do NOT recompute normalize_path — that is circular with the gate): for every gate-TRUE case, the wire path minus base, split on '/' after percent-decoding each segment and dropping empty segments, contains NO `.` or `..` segment AND its segment list equals the request path's segment list computed the same way (percent-decode each segment, drop empty segments, resolve in-root `.`/`..` with a plain stack written inline in the test) — i.e. the origin receives exactly the resource segments the policy judged; (c) hard-coded exploit set (`#`, `//..`, `\`) is FALSE. (a) fixes the function, never the test.
    - structural (W3): read crates/nono-proxy/src/*.rs via CARGO_MANIFEST_DIR; production text = before first `#[cfg(test)]`, dropping lines whose trimmed start is `//`. In reverse.rs: `parse_upstream_url(` occurs exactly once excluding its `fn` line (inside resolve_upstream_target; a comment mention at ~545 must not count); `Url::parse` occurs EXACTLY ONCE in reverse.rs production text (inside parse_upstream_url) so a new unguarded direct parse in reverse.rs fails; `resolve_upstream_target(` appears >= 3 times excluding its fn line; each call site precedes the next `check_host` in its function. Across all files: `Url::parse` in production text only in allowlist {oauth2.rs, route.rs, server.rs, reverse.rs}; anything else fails.
  </behavior>
  <action>
    Step 1: re-grep crates/ for `parse_upstream_url(`, `Url::parse`, `trim_end_matches('/')`, `rewrite_absolute`, h2/CONNECT forward paths; amend <context> enumeration and the allowlist if a further site builds an upstream URL from a client path (gate it).
    Step 2 (RED): write all tests above first, with forward_path_matches_policy stubbed `true` so they compile; run `cargo test -p nono-sandbox-proxy wr01_` and the updated ghsa_8r33 exploit-list test; capture red output — specifically the `//..` e2e showing the origin accepted on current code — for the SUMMARY.
    Step 3a (GREEN, source rule — moved from Task 2): in path_is_ambiguous after the existing decode, before the final resolve_dot_segments call: split the decoded pre-query path on '/'; return true when any `..` segment exists AND any segment that is empty and neither the first nor the last element exists (interior empty = `//`). Comment the rationale (fork behavior only): the matcher drops empty segments so `..` pops a real one, the forwarder keeps them so `..` pops the empty one. Record the accurate residual (NOT "both sides agree on segment identity"): `//` without `..` stays allowed; the matcher collapses it, so an origin that treats `a//b` (or a trailing `/`) as a distinct resource — e.g. an object store — may serve a different object than the allow rule named, but it cannot leave the matched prefix because `..`-with-interior-empty is rejected; this residual pre-dates this task. Put the same residual statement in SUMMARY.
    Step 3 (GREEN) config.rs: make normalize_path pub(crate); add `#[must_use] pub(crate) fn forward_path_matches_policy(route_upstream: &str, request_path: &str, wire_path: &str) -> bool`. EXACT RULE: base = path of Url::parse(route_upstream) (parse failure => false) with trailing '/' trimmed; wire_np = wire_path up to the first '?'; if wire_np does not start with base on a COMPONENT boundary (remainder empty or begins with '/'), return false; remainder empty => "/"; return normalize_path(remainder) == normalize_path(request_path) (normalize_path itself strips '?', percent-decodes, collapses empties, resolves dots; it does not truncate at '#'). The reference is the MATCHER's normalizer, deliberately NOT a url-crate-style canonical form: a self-canonical comparison would call the `//..` case equal (both sides keep the empty segment) and pass it. No exact-form (slash/trailing-slash) check is added because it cannot be shown to never false-deny. request_path is the exact string the policy evaluated: upstream_path at SPIFFE sites and for non-url_path modes; in url_path inject mode it is the post-transform string (phantom region replaced by credential), residual documented as T-mrh-04.
    Step 4 reverse.rs: add `fn resolve_upstream_target(route_upstream: &str, request_path: &str, upstream_url: &str) -> Result<Option<(String, u16, String)>>` calling parse_upstream_url (its ONLY non-test caller) and returning Ok(None) when the gate fails. Add `async fn deny_forward_path_mismatch(stream, ctx, service, method, matched_path)`: audit::log_denied with NetworkAuditDenialCategory::EndpointPolicy, route_id Some(service), reason `endpoint_policy.forward_path_mismatch: <METHOD> <pre-transform upstream_path> on service '<svc>'`, then send_error(stream, 403, "Forbidden"). NEVER put upstream_url, wire path or transformed_path in the reason/logs (url_path mode embeds the real credential). Replace the three direct calls with `let Some((upstream_host, upstream_port, upstream_path_full)) = resolve_upstream_target(..)? else { deny_forward_path_mismatch(..).await?; return Ok(()); };` BEFORE check_host and before any SPIFFE mint/token exchange. All routes are gated, including those with no endpoint constraint (cheap, catches url-crate surprises; safe per differential (a)). No cfg-gated Unix code touched; no unwrap/expect outside tests.
    Step 5 (IN-04): in ghsa_8r33_drive replace the acceptor flag + `sleep(150ms)` settle with a std::sync::mpsc channel: acceptor sends () on accept; positive cases `recv_timeout(5s)` (cannot flake low), negative cases assert nothing arrives within a bounded 500 ms window after the client response is read. Same (String, bool) return.
  </action>
  <verify>
    <automated>bash -c 'set -e; cd C:/Users/OMack/Nono; n=$(cargo test -p nono-sandbox-proxy wr01_ -- --list 2>/dev/null | grep -c ": test$"); echo listed=$n; [ "$n" -ge 12 ]; a=$(cargo test -p nono-sandbox-proxy wr01_ambiguous_ -- --list 2>/dev/null | grep -c ": test$"); [ "$a" -ge 2 ]; cargo test -p nono-sandbox-proxy wr01_ > wr01.out 2>&1 || { tail -40 wr01.out; exit 1; }; grep -qE "test result: ok\. [1-9][0-9]* passed" wr01.out; cargo test -p nono-sandbox-proxy ghsa_8r33_ > g.out 2>&1 || { tail -40 g.out; exit 1; }; grep -qE "test result: ok\. [1-9][0-9]* passed" g.out; echo TASK1_OK'</automated>
  </verify>
  <done>verify prints TASK1_OK (wr01_ --list >= 12, wr01_ambiguous_ --list >= 2, cargo exit 0 with nonzero passed for wr01_ and ghsa_8r33_); red output (incl. origin accepting `//..` on pre-change code) captured before GREEN; no `from_millis(150)` left in the harness.</done>
</task>

<task type="auto" tdd="true">
  <name>Task 2: Perturbation proofs (source rule already landed in Task 1)</name>
  <files>crates/nono-proxy/src/config.rs, crates/nono-proxy/src/reverse.rs</files>
  <action>
    Commit Task 1 first so `git checkout --` restores are safe. (The `//`+`..` source rule and its `wr01_ambiguous_` tests moved to Task 1 Step 3a; this task only proves each layer independently.)
    Perturbations (TEMPORARY, `git checkout -- <file>` after each, record outputs in SUMMARY):
    P1: delete the `path.contains('#')` early return and `c == '#'` arm (~1475, ~1487): the wr01_ `#` e2e test must still PASS (gate alone blocks, origin never accepts); the pre-existing `#` unit test must fail (proves the perturbation applied).
    P5: remove the new `//`+`..` rule: the `//..` e2e test must still PASS (gate alone blocks); the new ambiguity unit tests fail.
    P4: swap forward_path_matches_policy to a self-canonical rule (url-crate-style: percent-decode, keep empty segments, resolve dots WHATWG-style, compare to wire) AND disable the P5 rule: show the `//..` cases are NOT caught (e2e fails, origin accepts) — proves the matcher-referenced rule is what catches them.
    P2: bypass the gate at each of the three sites in turn (replace the wrapper call with raw parse_upstream_url, then drop the else-branch): a wr01_ test fails for handle_reverse_proxy (e2e) and the structural test fails for the two SPIFFE sites. If a SPIFFE e2e is infeasible (needs a live SPIFFE source), say so in the SUMMARY with structural evidence.
    P3: make forward_path_matches_policy always true: false-case units, differential (c) and the e2e exploits fail.
    End with `git diff --quiet -- crates/` clean.
  </action>
  <verify>
    <automated>bash -c 'set -e; cd C:/Users/OMack/Nono; git diff --quiet -- crates/; a=$(cargo test -p nono-sandbox-proxy wr01_ambiguous_ -- --list 2>/dev/null | grep -c ": test$"); [ "$a" -ge 2 ]; cargo test -p nono-sandbox-proxy wr01_ > w.out 2>&1 || { tail -40 w.out; exit 1; }; grep -qE "test result: ok\. [1-9][0-9]* passed" w.out; echo TASK2_OK_TREE_CLEAN'</automated>
  </verify>
  <done>SUMMARY holds P1, P2, P3, P4, P5 outputs (each showing which tests failed under the perturbation); tree clean after perturbations; all wr01_ (incl. wr01_ambiguous_) tests pass.</done>
</task>

<task type="auto">
  <name>Task 3: Full gates and commits</name>
  <files>crates/nono-proxy/src/reverse.rs, crates/nono-proxy/src/config.rs</files>
  <action>
    `cargo fmt --all` then `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`; `cargo test -p nono-sandbox-proxy` (full lib; existing ghsa_8r33_, capture-site and server tests must still pass; do not chase known Windows nono-cli baseline failures). `make` is not installed; Docker is not running and no cfg-gated Unix code is touched, so cross-target clippy is not required (state in SUMMARY; if the diff touches cfg-gated code, stop and report). Conventional lowercase commits, e.g. `test(proxy): add failing wr01 forward-path regressions`, `fix(proxy): gate forwarded path against matcher-evaluated path`, `fix(proxy): reject interior empty segment combined with dot-dot`, `test(proxy): signal origin accept via channel in ghsa_8r33 harness`. Each ends with `Signed-off-by: Oscar Mack Jr <oscar.mack.jr@gmail.com>` plus the Co-Authored-By trailer; no text implying upstream nolabs-ai/nono exposure. Do not push.
  </action>
  <verify>
    <automated>bash -c 'set -e; cd C:/Users/OMack/Nono; cargo fmt --all -- --check; cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used; cargo test -p nono-sandbox-proxy > full.out 2>&1 || { grep -E "FAILED|panicked" full.out | head -40; exit 1; }; grep -qE "test result: ok\. [1-9][0-9]* passed" full.out; ! grep -qE "test result: FAILED" full.out; echo TASK3_OK'</automated>
  </verify>
  <done>fmt, clippy, full proxy lib tests exit 0 with nonzero passed count; commits DCO-signed, lowercase, unpushed.</done>
</task>

</tasks>

<threat_model>
## Trust Boundaries
| Boundary | Description |
|----------|-------------|
| agent -> proxy request line | untrusted path crosses into matcher and url-crate forwarder |
| proxy -> origin | injected credential travels with the forwarded path |

## STRIDE Threat Register
| Threat ID | Category | Component | Disposition | Mitigation Plan |
|-----------|----------|-----------|-------------|-----------------|
| T-mrh-01 | Elevation/Tampering | matcher vs url::Url divergence (`#`, `//..`, tab, `\`, future quirks) | mitigate | matcher-referenced equality gate at all 3 sites (403) plus source ambiguity rule for `//`+`..` |
| T-mrh-02 | Information disclosure | url_path-mode credential in wire path leaking via deny reason/logs | mitigate | reason uses only pre-transform matched path; never log upstream_url/wire path |
| T-mrh-03 | DoS (false denial) | gate over-rejecting benign encodings | mitigate | decoded normalize_path comparison; differential (a) over non-ambiguous corpus |
| T-mrh-04 | Tampering | url_path inject-mode credential splice | accept | by design; ambiguity ran pre-transform; credential containing `#` fails closed (403, tested) |
| T-mrh-05 | Tampering | forward-proxy absolute-form path (server.rs) | accept | no endpoint policy/matched path there; host filter only |
</threat_model>

<verification>
wr01_ and ambiguity tests green; P1/P5 show gate alone blocks; P4 shows self-canonical rule would miss `//..`; fmt/clippy/full proxy tests exit 0.
</verification>

<success_criteria>
One pure `#[must_use]` matcher-referenced comparison used at every applicable forwarding site via one wrapper, structural class tests, live `//..` bypass closed at source and gate, IN-04 flake removed, evidence recorded in `.planning/quick/261014-mrh-proxy-forwarded-path-equality-gate-wr-01/261014-mrh-SUMMARY.md`.
</success_criteria>

<output>
Create `.planning/quick/261014-mrh-proxy-forwarded-path-equality-gate-wr-01/261014-mrh-SUMMARY.md` when done.
</output>
