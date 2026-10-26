# Phase 126.1 deferred items (out of scope for the plan that found them)

## From plan 126.1-21 (2026-10-23)

1. **Launch DACL write on a user-owned build-tree ancestor takes more than 10 minutes.**
   `AppliedAncestorReadAttributesGuard::snapshot_and_apply_targets` (exec_strategy_windows/mod.rs, plan 77-01) grants
   the package SID read-attributes on the user-owned ancestors of `resolved_program`. When the program is under
   `C:\Users\OMack\nono\target\debug\deps`, the DACL write on `target\debug` re-propagates inheritance over the
   whole build tree: no child had spawned after 10 minutes, with the supervisor CPU-bound. A probe program in a
   `%TEMP%` subdirectory still took about 137 s per launch, while `cmd.exe` (System32, not user-owned) takes about 1 s.
   This is a launch-latency defect for any confined program that lives in a large user-owned tree.
   It was not caused by plan 21. The live test works around it by running its probe from a temp directory.

2. **Leaked package-SID ACEs on the dev tree.** `C:\Users\OMack\nono`, `target`, `target\debug` and
   `target\debug\deps` carry many `S-1-15-2-*` ACEs for per-run package SIDs that no longer exist: `(RA)`,
   `(RD,X)` and inheritable `(OI)(CI)(M)` entries. Most predate plan 21. Two `(RA)` ACEs probably come from
   plan 21's two killed measurement runs: killing the test process skips the guard's Drop revert.
   The ACEs grant rights only to dead SIDs, but they are residue. They were not cleaned up here, because
   identifying which ACEs are safe to remove is outside this plan.

3. **The core library debug-logs the env var name on a successful `env://` load.** `nono::keystore::load_from_env`
   logs `tracing::debug!("Loaded secret from environment variable '{}'", var_name)`, so `-vv` shows the user-key
   variable name. Plan 21 made the agent session module's own errors and logs scheme-only (B-IN-10). The library
   line is shared by every keystore caller, so changing it is outside plan 21's file set.

4. **Credential Manager is readable from the WriteRestricted agent child** (measured, see 126.1-21-SUMMARY.md).
   `keyring://` is therefore excluded as a user-key source. The measurement shows that the WriteRestricted arm does
   not isolate the per-user credential API. Other per-user secret stores (for example DPAPI-protected data) were not
   measured, so what else a same-user WriteRestricted child can read remains open.

## From plan 126.1-34 (2026-10-24)

1. **R2-A-IN-03: `malformed_request` audit category decode incompatibility for older readers (DEFERRED, with reason).**
   `NetworkAuditDenialCategory::MalformedRequest` (`crates/nono/src/undo/types.rs`) has no `#[serde(other)]`
   variant, so a reader built against a core without the variant cannot decode a phase-126.1 audit trail that
   contains a `malformed_request` event (plan 126.1-31 now records it for oversize and malformed heads too).
   A tolerant `#[serde(other)]` variant is deliberately NOT added: it would reverse the Phase 115-02 D-09
   no-unknown-variant decision recorded on the enum's own documentation, and the bindings live in separate
   repositories outside this phase's file set. Documented in the contract's compatibility notes
   (`proj/AGENT-KEY-SESSION-CONTRACT.md`, section 8). Concrete follow-up, checked 2026-10-24:
   - nono-py: `denial_category_to_string` (`../nono-py/src/proxy.rs`) already encodes through the enum's serde derive
     (Phase 115-05 D-10), so it needs no code edit, only a rebuild against a core release that contains the variant.
     (The plan text expected a hand-written mirror to gain the variant; the code shows there is none.)
   - nono-ts: `../nono-ts/src/lib.rs` has no denial-category mirror today; nothing to add unless it re-exports
     audit events decoded by an older core.
2. **Launch latency from DACL propagation (still open; see plan 21 item 1).** Granting the package SID
   read-attributes on a user-owned ancestor of the program (`AppliedAncestorReadAttributesGuard`) re-propagates
   inheritance over large user-owned trees (more than 10 minutes under the build tree, about 137 s from a temp
   directory). Not specific to agent sessions. Listed in contract section 8.
3. **Leaked dead-SID ACEs (still open; extends plan 21 item 2).** Per-run package-SID ACEs, including deny ACEs
   reported on the receipts folder, remain on the receipts folder and on the repo directories after killed test
   runs skip the guard's revert. They name SIDs that no longer exist. Not cleaned up; identifying which are safe to
   remove is outside this phase.
4. **The core library debug-logs the `env://` variable name (still open; plan 21 item 3).**
   `nono::keystore::load_from_env` logs the name at debug level on a successful load; the agent-session module's
   own errors, logs and the plan 27/28 refusals never print it.
5. **Per-user secret stores other than Credential Manager are unmeasured (still open; plan 21 item 4).**
   DPAPI-protected data and similar were not tested against a `WriteRestricted` child.
6. **AppContainer and `BrokerLaunchNoPty` arms are unmeasured for agent sessions** and refused
   (`AGENT_SESSION_MEASURED_ARMS = [WriteRestricted]`). The credential-manager and grandchild probes measured
   `WriteRestricted` only.
7. **Message cosmetics found while writing the contract — RESOLVED in plan 126.1-34.** Two string literals added
   in this round embedded a long run of spaces from a line-continuation slip: the proxy refusal in
   `crates/nono-proxy/src/session_route.rs` (`refuse_user_key_credentials`) and a `warn!` text in
   `exec_strategy_windows/agent_session.rs` ("...but its receipt projection is missing..."). Both are now
   single-spaced and the contract's exception note is removed.

## From plan 126.1-44 (2026-10-24)

Residuals left by the round-3 gap closure (plans 126.1-35 to 126.1-43). Each is stated, with the same reason, in
`proj/AGENT-KEY-SESSION-CONTRACT.md` (sections 1, 3, 6.4 and 8).

1. **The tokio `BufReader` internal buffer is not zeroized (plan 39, T-126.1-173; accepted).** The proxy reads the
   request head through `tokio::io::BufReader`, whose internal buffer can hold `Proxy-Authorization` bytes and which
   exposes no mutable access to zero. The head buffers and the read-ahead copy are `Zeroizing`; this buffer is not.
   Reason: the bytes are the proxy SESSION token, which the child knows by design, so the class is the same as item 2.
   Follow-up, only if the class matters: replace the `BufReader` with a hand-rolled zeroizing reader.
2. **Credential copies inside `url`, hyper and tokio-rustls (T-126.1-144; accepted).** The `url::Url` parsed from a
   credential-bearing upstream URL (`url_path` and `query_param` modes only), hyper's `HeaderValue` and I/O buffers and
   tokio-rustls record buffers are not zeroizable from this crate. The other plan 40 residuals are listed in contract
   section 3 (e): `KeyMaterial::duplicate_for_route`, `parse_mint` (serde_json scratch buffer on an escaped key; hyper's
   un-zeroized response `Bytes`), the proxy session token in plain `String`s, and the fact that a scanner cannot prove
   absence of copies (the capacity tests are the primary guard). Follow-up: none in this repository.
3. **Broker-spawn reachability for a `WriteRestricted` child is unmeasured (plan 42, T-126.1-184; accepted).** Whether
   the child can ask COM, WMI or the Task Scheduler to start a process outside the job is not known. Such a process is
   not in the job, so the job drain neither waits for nor ends it. Follow-up: a live probe on the dev host, before any
   claim that covers "everything the child can start".
4. **The revoke context keeps a duplicate of the job handle (plan 41, R3-B-IN-02; kept on purpose).** The console
   handler and the panic hook read it lock-free, so it is not closed early; therefore `KILL_ON_JOB_CLOSE` is a backstop
   (hard kill, non-agent session) and the explicit terminate is the guarantee. Follow-up: only if those handlers start
   taking a lock, close the duplicate after the drain.
5. **Reverse-route bound sizing (plan 38, T-126.1-168; accepted).** 300 s idle and 3600 s overall (and the key's
   remaining TTL on a session route) were chosen for LLM and SSE streams and were not measured against the real
   services. The TTL cap has whole-second granularity (it can exceed the true remaining TTL by under 1 s), and the
   `send_error` calls on capture-deny paths are small client writes with no bound of their own. No end-to-end test drives
   a started `ProxyHandle` with a shortened bound (the session FQDN cannot be loopback). Follow-up: measure with the real
   services during Liam gate 1.
6. **Teardown residuals (plan 42; accepted).** The console handler waits on `run_lock` outside the 4 s close-event budget;
   the refusal emitter on the console path has no bound of its own (it runs before `.end.json`, after the revoke); an
   abandoned revoke worker may still complete and `.end.json` then says `key_revoked: false`.
7. **RESOLVED in plan 126.1-52 (R4-B-IN-01).** `UserKeyDigest::matches` now compares through `nono_proxy::token::constant_time_eq` over a `Zeroizing` candidate (test `user_key_digest_matches_constant_time`); the contract residual is withdrawn. Original text: **The supervisor-side user-key digest compare is not constant time (plan 40).** `UserKeyDigest::matches` uses `==` on
   two `[u8; 32]`; only the proxy-side compare is constant time. The compared value is launch-supplied and no child exists
   while it runs. Follow-up for the round-4 review: decide whether to move it to `token::constant_time_eq` (a one-line
   change in `nono-sandbox-cli`).
8. **Template-rule residuals (plan 36; accepted).** A literal `%NAME%` anywhere in an agent profile is refused; the
   capability banner of a NON-agent profile still shows the expanded path of a granted environment-sourced path; paths
   given by CLI flags are not shielded.
9. **Plan 21 item 3 is still open.** `nono::keystore::load_from_env` still debug-logs the `env://` variable name on a
   successful load. The template rule (plan 36) and the self-contained rule (plan 35) do not change it.
10. **SUPERSEDED by the receipt-sink setup (plan 126.1-53; contract section 6.4 "Operator setup" and "Receipt sink").** The ancestor part below still holds; the sink part is now the hardened-sink setup block, and its live check is the plan 126.1-53 operator UAT. Original text: **Operator-side, not code:** `C:\ProgramData\nono` must be owned by Administrators for any explicit agent profile to
    load (R3-B-WR-05). The remedy is printed by the refusal and written in contract section 6.4; its live effect on a
    scratch tree is the plan 126.1-44 operator UAT.

## From plan 126.1-53 (2026-10-25)

Residuals left by the round-4 gap closure (plans 126.1-45 to 126.1-52). Each is stated, with the same reason, in
`proj/AGENT-KEY-SESSION-CONTRACT.md` (sections 1, 3 (e), 4, 6.4 "Receipt sink" and 8).

1. **R4-A-IN-05 (DEFERRED, the only round-4 Info not fixed in code): DNS resolution and the per-address TCP connects
   sit outside every exchange bound.** `check_host` (`crates/nono-proxy/src/filter.rs:94`) resolves with
   `tokio::net::lookup_host` (no timeout of its own) and `connect_to_resolved` (`reverse.rs:2509`) tries each address in
   turn at 30 s each, so a request can be held for N x 30 s plus resolver time before the exchange deadline starts.
   Reason for deferral: in each reverse handler `check_host` and `connect_upstream` are separated by the request-body
   read (its own deadline, answered 408) and the capture request-body resolution, and the rate-limit gate sits just
   before `check_host` in an order pinned by `reverse_handlers_rate_limit_after_gate_before_check_host`. A single
   `timeout(bounds.connect, ..)` around the sequence would move those steps or also bound the body read, so the fix is not
   cheap (the operator allowed A-IN-05 only "if cheap"). The N x 30 s shape is documented in the contract's bounds table
   instead. Key safety is unaffected: `deadline_passed` is re-checked immediately before injection. Follow-up: resolve
   and connect under one bound inside `connect_upstream` (or a pre-resolved, bounded `check_host`), keeping the pinned
   order.
2. **Legacy chain records keep their creation ACL (accepted).** The setup block freezes existing records (inherited
   ACEs copied to explicit) and never moves, rewrites or deletes them, so their effective access is unchanged. A record
   written before plan 126.1-45 on a user-owned legacy sink gave the writing user full control (DELETE included), so a
   same-user `WriteRestricted` child may still delete it after the migration. Reason: rewriting or re-ACLing old records
   is exactly what the migration promises not to do. Follow-up: none, unless an operator chooses to re-ACL archived
   records by hand.
3. **Legacy sink, non-agent sessions: other sessions' closed chain files are deletable (accepted, operator decision
   2026-10-25).** Each session's own live chain file is held without FILE_SHARE_DELETE (plan 126.1-52), but a
   non-agent child on a legacy sink can still delete chain files that are no longer held. Reason: no DENY ACE can deny
   DELETE/FILE_DELETE_CHILD to a WRITE_RESTRICTED child (measured, plan 126.1-47); the migration closes it; agent
   sessions refuse a legacy sink. Follow-up: the operator runs the sink setup.
4. **The early upstream response on a failed write is discarded (T-126.1-222, accepted).** On a failed or timed-out
   upstream write the client gets a 502 and one `UpstreamConnectFailed` denial; any response the upstream already sent
   is not read or relayed. Reason: a failed write means the request may be incomplete, so relaying a response to it
   would be wrong. Follow-up: none.
5. **A projection held open past finish (T-126.1-224, accepted).** A third party that holds `.receipt.json` past the
   bounded retries at reconcile and at finish leaves the stale `Ran` projection on disk. It fails the
   projection-validity rule (hash != the last chain record's `leaf_hash`), two `nono_security` warnings mark it, and
   `.end.json` is written. No `.end.json` field was added. Follow-up: none; consumers apply the validity rule.
6. **The serde_json escape scratch buffer (T-126.1-212, accepted).** `serde_json::from_slice` uses an internal scratch
   buffer for strings with escapes (the mint response, a captured OAuth response, an OAuth2 token response) that this
   crate cannot zeroize. Same class as T-126.1-144. Follow-up: none in this repository.
7. **The shared `unknown-session.broker.jsonl` (T-126.1-202, accepted).** With per-file DACLs a second user's broker
   refuses to resume the first user's segment and degrades visibly. Safe session ids are the normal case. Follow-up:
   per-user names for the fallback segment, if this ever matters.
8. **Operator-side, not code: migrate the real `C:\ProgramData\nono\receipts`.** The operator host's real sink is Legacy
   (read-only check). Without the elevated setup block (contract section 6.4 "Receipt sink"), every agent session on
   that host is refused at the sink step (fail-secure). This is the operator's call and is not part of any UAT; no test
   writes under `C:\ProgramData\nono`.
9. **Other round-4 residuals, stated in the contract.** The JWT-SVID inside `spiffe_workload`; the exact-size
   `Zeroizing` clones from `get_or_refresh`; the `CapturePhantomStore::resolve` exact-size `Zeroizing` copy; the
   no-copy scanner's limits (closures, dispatch, `for`/`match` bindings, struct fields, non-view method results,
   type-annotation dependence, narrowed propagation); squatting `<victim>.jsonl` in a hardened sink (denial of service
   only); `nono-agentd` tenants are not agent sessions and their chain-file arm on a legacy sink is not covered and not
   measured; a hard supervisor kill releases the chain hold; the non-quiet `revoke_blocking` still drops its runtime
   normally (plan 44 item 6 extends to a detached blocking-pool resolver thread on the quiet path).
10. **Found while writing the contract (plan 126.1-53, not fixed: Task 1 changes no source).** `sink_hint_text`
    (`receipt_sink.rs:776`) embeds the six setup commands in a `LabelApplyFailed`/`DaclApplyFailed` hint, and those
    errors' `Display` appends ` (HRESULT: 0x<code>)` after the hint, i.e. on the last command line, so that line cannot be
    pasted verbatim (the R4-B-WR-02 class, on the legacy-sink hint path only; the agent-session refusal and the ACL
    remedies are unaffected). Contract section 5 tells the operator to drop the suffix. Follow-up: end the hint with a
    prose line, or render the block after the error, with a PowerShell-parser test like
    `agent_acl_remedy_parses_in_powershell`.

**Round-4 Info disposition.** Every round-4 Info is fixed in code except one: R4-A-IN-05 (item 1). R4-A-IN-01..04 and
R4-A-IN-07 were fixed in plans 126.1-50/51, R4-B-IN-01..05 in plans 126.1-47 and 126.1-52, and R4-A-IN-06 in plan
126.1-53 (`scripts/check-release-graph.sh`).

## From plan 126.1-64 (2026-10-26)

1. **Four reverse.rs structural tests read only the text before the FIRST `#[cfg(test)]` substring, and that substring
   occurs in a doc comment at about line 2703 (`find_header_end`'s "only `#[cfg(test)]` call sites exist").** The tests
   are `wr01_structural_all_upstream_parses_are_gated`, `spiffe_handlers_call_their_gate_before_check_host_and_mint`,
   `spiffe_handlers_scheme_gate_parsed_scheme_before_mint` and `reverse_handlers_rate_limit_after_gate_before_check_host`
   (each does `text.split("#[cfg(test)]").next()`). Everything they check today (the three handlers, `parse_upstream_url`,
   the one `Url::parse`) sits above that line, so they pass and are not wrong today. But a new `parse_upstream_url(` or
   `Url::parse` added below line ~2703 (`relay_response_streaming`, `read_capped_response`, `relay_response_with_capture`,
   ...) would be invisible to `wr01_structural_all_upstream_parses_are_gated`: the same truncated-region class as
   R5-A-IN-03. Pre-existing (not caused by plan 64; its new `#[cfg(test)]` items sit below that line and do not move the
   cut). Follow-up: give these four tests the item-aware `production_text()` of `reverse_close_tests`, plus an
   anti-vacuity assert that the region contains `pub async fn relay_response_with_capture<`.
   **RESOLVED in plan 126.1-65 (a036bc8f).** The four tests (and `wr01_structural_url_parse_allowlist`) read
   `reverse_close_tests::production_text_of(file)`, an item-aware removal of every top-level `#[cfg(test)]` item over
   the whole file, and `assert_full_reverse_production` requires `find_header_end`, `relay_response_with_capture` and
   `transform_query_param`. Perturbation: a production `Url::parse` added above `transform_query_param` (line ~5492)
   fails `wr01_structural_all_upstream_parses_are_gated` (`left: 2 right: 1`). Reading config.rs past its first
   `#[cfg(test)]` exposed its production `Url::parse` in `forward_path_matches_policy`, now reviewed and allowlisted.
