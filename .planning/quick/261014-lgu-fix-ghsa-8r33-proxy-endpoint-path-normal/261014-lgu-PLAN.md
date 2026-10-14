---
phase: quick-261014-lgu
plan: 01
type: execute
wave: 1
depends_on: []
files_modified:
  - crates/nono-proxy/src/config.rs
  - crates/nono-proxy/src/reverse.rs
  - crates/nono-cli/src/query_ext.rs
autonomous: true
requirements: [GHSA-8r33-hr9m-69wh, UPST-1828]
must_haves:
  truths:
    - "An agent restricted to /v1/public/** cannot reach /v1/public/../secrets with injected credentials (stage 1: dot-segments collapse before matching, so the request matches no allow rule / hits the deny rule)"
    - "Paths containing ';' (servlet path params e.g. /v1/public/..;x/secrets), '\\', raw %2e/%2f, residual '%' after one decode (double-encoding), or control chars are DENIED when the route has any L7 constraint, at both CompiledEndpointRules::is_allowed and CompiledEndpointPolicy::evaluate, and via the reverse.rs gate (403, nothing forwarded)"
    - "DELIBERATE DIVERGENCE (operator decision, more restrictive than upstream 61cd22bf/0905d0d9): a '..' that would pop above root (e.g. /x/../../v1/y) is AMBIGUOUS and DENIED at both is_allowed and evaluate (deny label endpoint_policy.ambiguous_path), never clamped to /v1/y, because route upstreams can carry a base path (reverse.rs:346 joins upstream.trim_end_matches('/') + path) and the origin would resolve https://h/api/x/../../v1/y to /v1/y outside the route base with the credential injected. In-root '..' (/v1/public/../secrets) is still collapsed and judged by rules"
    - "Routes with no endpoint constraints keep raw pass-through (empty rules => allow-all; allows_all_without_l7 policy ignores ambiguity)"
    - "Benign encodings upstream still accepts (/repos/myrepo/%69ssues, /a/x%20y/b, literal /a/../b, ';' or '%2e' only in the query string) are NOT flagged ambiguous"
    - "Single '*' in an endpoint path pattern no longer crosses '/'; '**' still does (in nono-proxy matchers AND nono-cli query_ext display matcher)"
  artifacts:
    - path: "crates/nono-proxy/src/config.rs"
      provides: "path_is_ambiguous (incl. above-root escape via shared resolve_dot_segments helper), dot-segment collapsing normalize_path, literal_separator GlobBuilder at all 3 compile sites, ambiguity rejection in is_allowed + evaluate, #[derive(Debug)] on EndpointPolicyOutcome"
      contains: "fn path_is_ambiguous"
    - path: "crates/nono-proxy/src/reverse.rs"
      provides: "end-to-end gate test with a local 127.0.0.1 TcpListener upstream (incl. base-path upstream): exploit paths get 403 and listener never accepts; clean control reaches listener"
    - path: "crates/nono-cli/src/query_ext.rs"
      provides: "literal_separator(true) in path_matches_endpoint_rules + regression test"
  key_links:
    - from: "crates/nono-proxy/src/reverse.rs (gate ~119, policy ~155)"
      to: "CompiledEndpointRules::is_allowed / CompiledEndpointPolicy::evaluate"
      via: "both call path_is_ambiguous before normalize_path"
      pattern: "path_is_ambiguous"
---

<objective>
Port upstream fixes for GHSA-8r33-hr9m-69wh (stage 1 dot-segments from 0905d0d9, stage 2 ambiguity rejection from 61cd22bf) and #1828 (f42dfa9b, `*` must not cross `/`) into the fork's nono-proxy. Port by hand; do not cherry-pick (fork config.rs diverged).

Purpose: the proxy matches a normalized path but forwards the raw path; any normalization disagreement with the upstream server lets a restricted agent reach a denied resource with the injected credential.
Output: fixed config.rs matchers, reverse.rs end-to-end regression, query_ext.rs parity, recorded failing-before output.

Scope guard: OUT OF SCOPE are WebSocket tunneling from 0905d0d9 and `CompiledUpgradeRules` (does not exist in the fork; do NOT create it), and the tls_intercept/h2_forward.rs hunk from f42dfa9b (file absent in fork).

Package names (project lesson: selector silently runs 0 tests): proxy = `nono-sandbox-proxy` (lib `nono_proxy`), cli = `nono-sandbox-cli`. Every cargo test verify step must exit 0 AND report >=1 test run (inspect "test result: ... N passed" with N>=1, or `--list` first). `make` is not installed; use cargo directly.
</objective>

<execution_context>
@$HOME/.claude/get-shit-done/workflows/execute-plan.md
@$HOME/.claude/get-shit-done/templates/summary.md
</execution_context>

<context>
@.planning/STATE.md
@.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md
@.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/inputs/upstream-ghsa.md
@crates/nono-proxy/src/config.rs
@crates/nono-proxy/src/reverse.rs
@crates/nono-cli/src/query_ext.rs

Reference diffs (read with git, port by hand):
- `git show 61cd22bf -- crates/nono-proxy/src/config.rs crates/nono-proxy/src/server.rs`
- `git show 0905d0d9 -- crates/nono-proxy/src/config.rs` (ONLY the normalize_path dot-segment hunk + its two normalize_path tests)
- `git show f42dfa9b`

Class enumeration already done by the planner (executor must re-run `grep -rn "normalize_path\|Glob::new\|GlobBuilder\|is_allowed(\|\.evaluate(" crates` and confirm):
- Endpoint matching callers in nono-proxy: ONLY reverse.rs:119 (`endpoint_rules.is_allowed`) and reverse.rs:155 (`endpoint_policy.evaluate`), both fed `upstream_path`. connect.rs / forward-proxy / CONNECT / credential paths do NOT match endpoint rules (host-level only) => N/A, record in SUMMARY. No tls_intercept dir in the fork.
- config.rs Glob compile sites: compile() ~1170, compile_policy_rules ~1314, test-only endpoint_allowed ~1364 (three sites for literal_separator).
- nono-cli/src/query_ext.rs:388 has its OWN normalize_path + `globset::Glob::new` at ~416: display/diagnostic only (doc says "not access control"). Apply literal_separator(true) (as upstream did); do NOT port ambiguity/dot-segment there (record as N/A: diagnostic only, upstream did not touch it).
- Existing tests using single `*`: config.rs ~1936, 2014-2145, 2371 (/admin/*), 2438 (/sensitive/*), query_ext.rs ~1230 (/public/*). After literal_separator, re-check each still asserts what it meant; where a test relied on `*` crossing `/`, change the PATTERN to `**` (as upstream did in h2_forward) and note it in SUMMARY.

Design decisions (record in SUMMARY):
1. Forwarded path stays the RAW path (match upstream; reverse.rs forwards raw upstream_path). Executor must confirm by reading reverse.rs where the upstream request line is built. Because raw is forwarded, normalization alone is unsafe: ambiguous paths are DENIED, not normalized-and-allowed. Plain literal `.`/`..` segments are safe because both sides resolve them identically, so normalize_path collapses them for matching (stage 1) and they are not flagged ambiguous.
2. Ambiguity is checked in is_allowed unconditionally when rules non-empty (empty => allow-all unchanged) and in evaluate only when `!self.allows_all_without_l7()`. Deny label `endpoint_policy.ambiguous_path`.
3. Above-root `..` is DENIED (operator decision; deliberate divergence from upstream, which clamps). Single source of truth: one private helper `resolve_dot_segments(decoded_path_no_query) -> (Vec<String> segments, bool escaped_root)` in config.rs. `normalize_path` uses the segments (clamping there is harmless because every match site calls path_is_ambiguous first; its doc comment must say it is NOT safe on unvetted paths); `path_is_ambiguous` uses the `escaped_root` flag (after the same split-on-'?' and single decode_binary+from_utf8_lossy).
4. Query string is exempt from ambiguity (split on '?' first), mirroring upstream.
</context>

<tasks>

<task type="auto" tdd="true">
<name>Task 1: Failing regression tests first (both match sites + reverse.rs gate + #1828), recorded as FAILING on current code</name>
<files>crates/nono-proxy/src/config.rs, crates/nono-proxy/src/reverse.rs, crates/nono-cli/src/query_ext.rs</files>
<behavior>
- config.rs tests (add inside existing `mod tests`, reuse its `check` helper at ~1886):
  - normalize_path_collapses_dot_segments: "/a/../b"=>"/b", "/a/./b"=>"/a/b", "/a/b/.."=>"/a"
  - normalize_path_clamps_traversal_above_root (documents the helper's clamp, only reachable after the ambiguity gate): "/a/../../b"=>"/b", "/../../.."=>"/", ".."=>"/"
  - path_is_ambiguous_flags_above_root_escape: "/x/../../v1/y", "/../v1/y", "/..", "/a/b/../../../c" and decoded-once variants are ambiguous; in-root "/a/../b", "/v1/public/../secrets", "/a/b/../.." (lands exactly at root) are NOT ambiguous
  - above-root escape via is_allowed AND evaluate: rule GET "/v1/**" (and explicit policy allow "/v1/**"); "/x/../../v1/y" is denied at is_allowed (false) and evaluate (Deny, label endpoint_policy.ambiguous_path)
  - stage 1 via is_allowed: rule GET "/v1/public/**"; is_allowed("GET","/v1/public/../secrets") is false; "/v1/public/info" true
  - stage 1 via evaluate: explicit policy default deny, allow "/v1/public/**", deny "/v1/secrets/**": evaluate of "/v1/public/../secrets/token" is Deny; also a policy with default Allow + deny "/v1/secrets/**" denies "/v1/public/../secrets/token"
  - path_is_ambiguous_flags_upstream_divergent_paths / _allows_normal_paths: mirror 61cd22bf cases exactly (including `/repos/myrepo/%69ssues`, `/a/x%20y/b`, `/a/../b`, `/v1/tasks?filter=a;b&x=%2e` NOT ambiguous; `..;jsessionid=1`, `%2e%2e`, `%2E%2E`, `%2f`, `%252e`, `%253b`, `\`, `%5c`, `%00` ambiguous)
  - stage 2 via evaluate: test_endpoint_policy_denies_path_parameter_traversal (labels `endpoint_policy.ambiguous_path` for the four exploit paths from 61cd22bf), test_endpoint_policy_without_l7_rules_ignores_ambiguity
  - stage 2 via is_allowed: test_endpoint_rules_reject_ambiguous_paths (incl. empty rules stay allow-all)
  - #1828: port test_endpoint_rule_single_wildcard_rejects_multi_segment (single `*` rejects multi-segment, `**` accepts) and add the same assertions through CompiledEndpointRules::is_allowed AND CompiledEndpointPolicy::evaluate (compile_policy_rules site), not only the test-only `check` helper.
- reverse.rs end-to-end gate test: model on the existing endpoint-deny test near reverse.rs:4095-4260 (drives the handler with a RouteStore + endpoint rules; denial returns before any upstream TLS connect). Cover BOTH gates: (a) legacy `endpoint_rules` GET "/v1/public/**" and (b) explicit `endpoint_policy`. unwrap/expect allowed only inside the #[cfg(test)] module. UPSTREAM MUST BE A LOCAL LISTENER, not `https://example.invalid` (otherwise 403 is indistinguishable from a connect failure and the control ends 502): bind `std::net::TcpListener::bind("127.0.0.1:0")`, `set_nonblocking(true)`, route upstream `http://127.0.0.1:<port>` (and a second case `http://127.0.0.1:<port>/api` with a base path). For each exploit (`/svc/v1/public/../secrets/token`, `/svc/v1/public/..;x/secrets/token`, `/svc/v1/public/%2e%2e/secrets/token`, `/svc/v1/public/%252e%252e/secrets/token`, `/svc/v1/public/..%5csecrets/token`) assert the client receives 403 AND the listener never accepted a connection (after the response, a non-blocking `accept()` returns `ErrorKind::WouldBlock`; allow a ~100ms settle before asserting). Add the above-root exploit `/svc/x/../../v1/y` against BOTH the plain upstream and the `http://127.0.0.1:<port>/api` base-path upstream (403 + listener never accepted, for legacy `endpoint_rules` and explicit `endpoint_policy`). Clean allowed-path control: assert the response is NOT 403 AND the listener DID accept a connection (bounded wait); the listener may just close, so tolerate a 502 for the control. Also add an in-root `..` case (`/svc/v1/public/../secrets/token`) denied by rules (not by ambiguity) with 403 + listener never accepted. The fork's server.rs has no `declarative_route`/`send_raw_request` helpers; do not port 61cd22bf's server.rs test verbatim. (If the existing reverse.rs harness cannot drive an http:// upstream, extend the helper minimally and note it in SUMMARY.) Prefer the reverse.rs-level pattern; a server.rs-level test is optional.
- query_ext.rs test: port test_path_matches_endpoint_rules_single_wildcard_rejects_multi_segment from f42dfa9b.
- Perturbation proof: for every discovery/enumeration style assertion above, the tests must assert on BOTH is_allowed and evaluate (not one function by name); after Task 2, temporarily neutralize the ambiguity check in ONE site (e.g. comment out the call in is_allowed only) and confirm at least one test fails, then restore. Record this in SUMMARY.
</behavior>
<action>
Add the tests above. NAMING: every new test in config.rs and reverse.rs MUST carry the shared prefix `ghsa_8r33_` (e.g. `ghsa_8r33_path_is_ambiguous_flags_upstream_divergent_paths`) so one cargo filter selects them all (cargo accepts a single TESTNAME positional; never read the exit code of a `| grep` pipe). The query_ext.rs test is `ghsa_8r33_single_wildcard_rejects_multi_segment`. Do not touch non-test code in this task EXCEPT what is strictly required to compile the tests (a stub `fn path_is_ambiguous(_: &str) -> bool { false }` placed next to normalize_path so the tests compile and FAIL on behavior rather than on a build error; mark it clearly as replaced in Task 2). Also add `#[derive(Debug)]` to `EndpointPolicyOutcome` (test `panic!("{other:?}")` needs it; same as upstream). No unwrap/expect restrictions apply inside test modules only if the module already carries `#[allow(clippy::unwrap_used)]`; follow the existing module convention.

Then run the new tests against the unfixed matchers and capture output to the SUMMARY: `cargo test -p nono-sandbox-proxy` (expect the new stage-1, stage-2, and #1828 tests to FAIL, pre-existing tests to pass) and `cargo test -p nono-sandbox-cli ghsa_8r33_` (expect FAIL; run `-- --list` first to prove >=1 selected). Confirm the failure messages are assertion failures on the vulnerable behavior (e.g. `..` path allowed), not compile errors or "0 tests". Commit tests-only with message `test(proxy): add failing regressions for endpoint path normalization bypass` plus DCO and attribution trailers. Do not push.
</action>
<verify>
<automated>bash -c 'N=$(cargo test -p nono-sandbox-proxy ghsa_8r33_ -- --list 2>/dev/null | grep -c ": test$"); [ "$N" -ge 1 ] || { echo "no ghsa_8r33_ tests selected"; exit 1; }; OUT=$(cargo test -p nono-sandbox-proxy ghsa_8r33_ 2>&1); RC=$?; echo "$OUT" | grep "test result"; [ "$RC" -ne 0 ] || { echo "red phase expected nonzero exit"; exit 1; }; echo "$OUT" | grep -Eq "test result: FAILED\. [0-9]+ passed; [1-9][0-9]* failed"'</automated>
</verify>
<done>New tests exist covering is_allowed, evaluate, reverse.rs gate, and query_ext; run output captured showing them failing for the right reason on the unfixed matchers; tests-only commit made with DCO sign-off.</done>
</task>

<task type="auto" tdd="true">
<name>Task 2: Port the fix (dot-segment normalization + path_is_ambiguous rejection) to both match sites</name>
<files>crates/nono-proxy/src/config.rs</files>
<action>
Per 0905d0d9 (normalize_path hunk only) plus operator decision (deny above-root): introduce private `fn resolve_dot_segments(decoded_no_query: &str) -> (Vec<String>, bool)` doing ordered segment resolution (skip empty, ignore ".", pop on "..", push otherwise); the bool is true if any ".." was seen with an empty stack (escaped root). In config.rs `normalize_path`, replace the filter-empties/join step with ordered segment resolution: skip empty segments, ignore ".", pop on ".." (clamped at root in normalize_path only), push otherwise; empty result => "/", by calling resolve_dot_segments and discarding the flag. Keep the existing split-on-'?'-before-decode order and decode_binary + from_utf8_lossy. Update its doc comment to mention dot-segment collapsing.

Per 61cd22bf: replace the Task 1 stub with the real `fn path_is_ambiguous(path: &str) -> bool`: strip query at first '?'; lowercase copy; return true if it contains "%2e" or "%2f"; else decode once (decode_binary + from_utf8_lossy) and return true if any char is ';', '\\', '%', or is_control(); finally return true if `resolve_dot_segments(decoded).1` (above-root escape; deliberate divergence from upstream, design decision 3). Decode once and share the string between the char scan and the escape check. Document why raw path forwarding makes rejection necessary rather than normalization, and cite GHSA-8r33-hr9m-69wh (public upstream advisory). Call sites:
- `CompiledEndpointRules::is_allowed`: after the empty-rules early return `true`, `if path_is_ambiguous(path) { return false; }` before normalize_path.
- `CompiledEndpointPolicy::evaluate`: first statement `if !self.allows_all_without_l7() && path_is_ambiguous(path)` return `EndpointPolicyOutcome::Deny { reason: Some("request path contains segments an upstream may resolve differently than the endpoint policy matcher (path parameters, encoded separators, or double-encoding); refusing to forward"), rule_label: "endpoint_policy.ambiguous_path".to_string() }`.
- Test-only `endpoint_allowed` helper: mirror the same ambiguity check so tests using `check` exercise the production semantics (otherwise the helper silently diverges from production).
Update the doc comments of is_allowed/evaluate to state ambiguous paths never match / are denied. Do NOT create CompiledUpgradeRules or any WebSocket code. Do NOT alter reverse.rs forwarding: confirm by reading that the raw `upstream_path` is what is forwarded and record that confirmation as design decision 1 in SUMMARY. Also read reverse.rs:~346 and record the base-path join as the rationale for design decision 3. Fail secure: no `unwrap`/`expect`; ambiguity decided before any normalization.

Run the Task 1 tests again; all stage-1/stage-2 tests and the reverse.rs gate test must now pass. Then do the perturbation proof described in Task 1 (neutralize the check in is_allowed only, observe a failure, restore; likewise evaluate only) and record results. Commit `fix(proxy): reject ambiguous endpoint paths and collapse dot-segments before matching` with DCO + attribution trailers. Do not push.
</action>
<verify>
<automated>bash -c 'OUT=$(cargo test -p nono-sandbox-proxy 2>&1); RC=$?; echo "$OUT" | grep "test result"; [ "$RC" -eq 0 ] || exit 1; echo "$OUT" | grep -Eq "test result: ok\. [1-9][0-9]* passed; 0 failed" || exit 1; [ "$(cargo test -p nono-sandbox-proxy ghsa_8r33_ -- --list 2>/dev/null | grep -c ": test$")" -ge 1 ]'</automated>
</verify>
<done>Stage 1 and stage 2 regression tests pass at both match sites and through the reverse.rs gate; perturbation proof recorded (each single-site neutralization makes a test fail); raw-vs-normalized forwarding decision recorded; fix commit made.</done>
</task>

<task type="auto" tdd="true">
<name>Task 3: Absorb #1828 (literal_separator) at all match sites + full verification gates</name>
<files>crates/nono-proxy/src/config.rs, crates/nono-cli/src/query_ext.rs</files>
<action>
Per f42dfa9b: in config.rs change `use globset::Glob;` to `use globset::GlobBuilder;` and replace each `Glob::new(&path)` with `GlobBuilder::new(&path).literal_separator(true).build()` at all three sites (CompiledEndpointRules::compile, compile_policy_rules, test-only endpoint_allowed); keep the existing error message format. In nono-cli/src/query_ext.rs `path_matches_endpoint_rules`, switch to `globset::GlobBuilder::new(&r.path).literal_separator(true).build()` so the display matcher agrees with the proxy; update the doc comment to note the literal_separator parity. Do not port the tls_intercept/h2_forward.rs hunk (absent in fork).

Audit existing single-`*` tests (listed in context): any that relied on `*` crossing `/` get their pattern changed to `**` with a SUMMARY note; none may be deleted or weakened. Grep embedded profiles/policy data (`crates/nono-cli/data/*.json`) and docs for endpoint `path` patterns using a single trailing `*` that previously crossed `/` (planner's grep found only docs profile-authoring-guide.md lines ~202/203/301: `issues/*`, `*/comments`, `my-org/*/issues`, which are single-segment intent and stay valid); record any behavior change for users in SUMMARY.

Run gates (no `make`):
1. `cargo test -p nono-sandbox-proxy` (exit 0, N>=1 passed)
2. `cargo test -p nono-sandbox-cli ghsa_8r33_` (`-- --list` first proves >=1 selected; exit 0, N>=1 passed); also `cargo test -p nono-sandbox-cli query_ext` for regressions in existing display tests
3. `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`
4. `cargo fmt --all -- --check`
No cfg-gated Unix code is touched, so the cross-target clippy gates are not triggered; state this explicitly in SUMMARY (query_ext.rs has linux-gated fns elsewhere but this change is outside them; if the executor edits inside any cfg-gated region, run the CLAUDE.md cross-target clippy gates instead of claiming N/A). Commit `fix(proxy): make * stop at / in endpoint path patterns` with DCO + attribution trailers. Do not push.
</action>
<verify>
<automated>bash -c 'set -e; P=$(cargo test -p nono-sandbox-proxy 2>&1); echo "$P" | grep "test result"; echo "$P" | grep -Eq "test result: ok\. [1-9][0-9]* passed; 0 failed"; [ "$(cargo test -p nono-sandbox-cli ghsa_8r33_ -- --list 2>/dev/null | grep -c ": test$")" -ge 1 ]; C=$(cargo test -p nono-sandbox-cli ghsa_8r33_ 2>&1); echo "$C" | grep "test result"; echo "$C" | grep -Eq "test result: ok\. [1-9][0-9]* passed"; cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used; cargo fmt --all -- --check'</automated>
</verify>
<done>`*` no longer crosses `/` in proxy matchers (rules + policy) and query_ext display matcher while `**` still does; all four gates green with >=1 test run in each test command; class-wide caller enumeration (reverse.rs sites fixed, connect/forward-proxy N/A, query_ext literal_separator-only) recorded in SUMMARY.</done>
</task>

</tasks>

<threat_model>
## Trust Boundaries

| Boundary | Description |
|----------|-------------|
| sandboxed agent -> reverse proxy | Untrusted request path crosses here; proxy injects credentials on allowed requests |
| proxy -> upstream origin | Raw path is forwarded; origin may normalize differently than the proxy matcher |

## STRIDE Threat Register

| Threat ID | Category | Component | Disposition | Mitigation Plan |
|-----------|----------|-----------|-------------|-----------------|
| T-lgu-01 | Elevation of Privilege | config.rs normalize_path / reverse.rs gate | mitigate | Stage 1: collapse `.`/`..` before matching so /v1/public/../secrets matches the secrets rules; tested at is_allowed, evaluate, and the reverse.rs gate |
| T-lgu-02 | Elevation of Privilege | config.rs path_is_ambiguous | mitigate | Stage 2: deny `;`, `\`, raw %2e/%2f, residual %, control chars when L7 constraints exist, at both match sites; raw path still forwarded so rejection (not normalization) is the control |
| T-lgu-03 | Elevation of Privilege | `*` crossing `/` in endpoint globs | mitigate | literal_separator(true) at all compile sites + query_ext; over-permissive single-star rules no longer match multi-segment paths |
| T-lgu-06 | Elevation of Privilege | above-root `..` with base-path route upstream | mitigate | Operator decision: `..` popping above root is ambiguous and denied at is_allowed + evaluate (resolve_dot_segments escape flag); tested at both sites and end-to-end through reverse.rs with an `http://127.0.0.1:<port>/api` upstream, listener never accepted. Deliberately stricter than upstream |
| T-lgu-04 | Denial of Service | path_is_ambiguous over-rejection of legit encoded paths | accept | Mirrors upstream accepted trade-off; benign single-decode encodings (%69, %20) and query-string `;`/`%` still pass (tested); routes without L7 constraints are untouched |
| T-lgu-05 | Information Disclosure | query_ext display matcher drift | accept | Diagnostic only, not access control; literal_separator parity added, ambiguity logic intentionally not ported |
</threat_model>

<verification>
- `cargo test -p nono-sandbox-proxy` exit 0, >=1 test, 0 failed
- `cargo test -p nono-sandbox-cli ghsa_8r33_` runs >=1 test, passes
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean
- `cargo fmt --all -- --check` clean
- SUMMARY records above-root denial as a deliberate, more-restrictive divergence from upstream 61cd22bf/0905d0d9 (with the base-path rationale)
- SUMMARY contains the pre-fix failing test output (Task 1), perturbation-proof record, caller-class enumeration, and the raw-vs-normalized forwarding decision
- `git log` shows 3 commits, all with DCO sign-off; nothing pushed
</verification>

<success_criteria>
Both exploit stages (`/v1/public/../secrets`, `/v1/public/..;x/secrets`, plus `\`, `%2e`, double-encoding variants) are denied at the reverse-proxy gate with 403 and never forwarded; legitimate encoded paths and unconstrained routes behave as before; above-root `..` is denied (also against a base-path upstream); `*` stops at `/`; regressions demonstrably failed before the fix; all gates green.
</success_criteria>

<output>
Create `.planning/quick/261014-lgu-fix-ghsa-8r33-proxy-endpoint-path-normal/261014-lgu-SUMMARY.md` when done
</output>
