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
   type-annotation dependence, narrowed propagation); squatting `<victim>.jsonl` in a hardened sink (**corrected by
   plan 126.1-71, R5-B-WR-03:** the original "denial of service only" was false. Session ids are listable by every
   local user, and before plan 126.1-62 another user could plant a well-formed `<sid>.broker.jsonl` that
   `nono receipt verify` reported as verified, i.e. ADD records to a victim's session. Since plan 126.1-62 a planted
   segment fails verify as foreign, foreign writer or not-produced; what remains is denial of service plus a whole
   session planted under an unused id, which verifies with the planter's writer SID); `nono-agentd` tenants are not agent sessions and their chain-file arm on a legacy sink is not covered and not
   measured; a hard supervisor kill releases the chain hold; the non-quiet `revoke_blocking` still drops its runtime
   normally (plan 44 item 6 extends to a detached blocking-pool resolver thread on the quiet path).
10. **RESOLVED in plan 126.1-58 (1f4d124e; R5-B-IN-03, R5-C-IN-12).** Every printed block ends on the prose line
    `REMEDY_TERMINATOR`, so the ` (HRESULT: 0x..)` suffix and the `RequireReceipts` wrapping land on prose; the hint
    names one of four causes; `sink_hint_parses_in_powershell` runs 30 forms (2 sinks x 5 errors x bare, wrapped and
    rendered) through PowerShell 5.1's parser with no `HRESULT` on a command line; the `RequireReceipts` abort has its
    own render arm. Rendered last line of a label/DACL error: `End of the elevated commands; nothing on or after this
    line is a command. Re-run nono once every line above has completed. (HRESULT: 0x00000005)`. Contract section 5
    and section 8 withdraw the paste caveat. Original text: **Found while writing the contract (plan 126.1-53, not fixed: Task 1 changes no source).** `sink_hint_text`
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

## From plan 126.1-71 (2026-10-26)

Residuals and decisions left by the round-6 gap closure (plans 126.1-54 to 126.1-70) of the round-5 review. Each is
stated, with the same reason, in `proj/AGENT-KEY-SESSION-CONTRACT.md` (sections 1, 3 (e), 4, 5, 6.4 "Receipt sink",
8 and the compatibility notes). Each item has a reason and a follow-up.

### Decisions taken unattended (operator said "run unattended", 2026-10-25)

1. **Broad-grant refusal ON (plan 126.1-57).** A Legacy sink on which Everyone, Authenticated Users, Users or
   Interactive holds any `REACL_OR_DELETE_CLASS` right is refused with no write, for every session, by the guard and
   by the writer (CLI and broker). Reason: on that shape any local user can re-ACL and delete records, so receipts
   written there would look authoritative while being removable by anyone (measured `other_user_sink_mask=0x001f01bf`
   on `cr01_grant`). Follow-up: none; the operator migrates the sink.
2. **Owner rule = current user only (plan 126.1-55).** A sink capped by OWNER RIGHTS is Hardened only if its owner is
   the CURRENT user (or a trusted SID); another user's capped sink is `Legacy(ForeignOwner)`. Reason: a foreign
   owner's retained WRITE_DAC handle cannot be ruled out from the descriptor (premise 3 measured). Consequence: a
   writer-created sink is Hardened for its creator only. Follow-up: on multi-user hosts the operator brings the sink
   to the administrator-built form.
3. **Verify FAILS a missing expected broker segment (plan 126.1-62).** The broker segment is expected only when the
   LAST primary record is `Ran` with `BrokerLaunch`/`BrokerLaunchNoPty` (decided from the record, no schema change).
   Reason: the broker segment writer has existed since 2026-08-16 (`70ebe6ee`), so a missing segment means a writer
   bug or a deletion, not "never produced". Measured read-only over the operator host's real sink: 396 sessions,
   371 OK (315 primary-only LEGACY, 39 LEGACY primary+broker same owner, 17 protected) and **25 FAIL**: the
   2026-09-05..09-08 sessions whose last record is `BrokerLaunchNoPty` `Ran` with no broker segment. Kept
   fail-closed. Follow-up (operator): investigate those 25 sessions (writer bug or deletion); do not relax the rule.
4. **Pre-plan-45 segments get the LEGACY verdict (plan 126.1-62).** `LEGACY (unprotected segment: chain checked,
   provenance limited to the owner)`, verify passes; mixed protected/legacy FAILS. Reason: failing all history would
   make verify useless on every upgraded host, while a "protected" verdict would be false for an unprotected DACL.
   Follow-up: none.
5. **The gate's writes to the real sink are a recorded footprint.** The test gate's integration binaries write
   receipts to `C:\ProgramData\nono\receipts` by design (`resolve_sink_dir` refuses relocation in a non-test
   build). Reason: relocating would need a production override, which the phase refuses. Follow-up: every round
   records the before/after deep snapshot (item 21 below for this round).

### Residuals (accepted unless stated)

6. **Admin-side TOCTOU in the setup block (plan 126.1-58, T-126.1-252).** The `throw` link checks run before the
   `takeown`/`icacls` lines; a swap of the parent or sink for a link between them gets elevated commands applied to
   the link's target, and a `throw` stops only its own pasted line. Reason: a pasted PowerShell block cannot hold a
   handle across lines. Follow-up: only if it matters, ship the setup as one elevated script that opens no-follow
   handles, or a signed helper.
7. **Retained handles (plans 126.1-54, -55).** A handle opened with WRITE_DAC/WRITE_OWNER/DELETE on the sink, its
   parent or a record BEFORE the sink reached the hardened shape keeps that access (premise 3,
   `retained_handle_reacl_succeeded=true`); no DACL change revokes it. For a sink an administrator did not create,
   the setup notes offer replacing it with a fresh one. Same-user variant (T-126.1-239, plan-checker info 10): a
   current-user-capped sink is Hardened for that user even if one of that user's own processes kept a pre-cap
   WRITE_DAC handle; deliberately wider than review fix 2, because only same-user processes from before the cap can
   hold one. Follow-up: none in code; operator replaces non-admin sinks if it matters.
8. **The serde_json escape scratch buffer (T-126.1-212, unchanged).** Since plan 126.1-63 it is the ONLY copy left on
   the token-bearing JSON parse (`parse_json_zeroizing` zeroizes the trailing-data, mid-parse and duplicate-key
   drops; the backstop copies no key). Reason: internal to serde_json. Follow-up: none in this repository.
9. **Request-side and mint parses are out of the zeroizing-parse class (plan 126.1-63).** `resolve_capture_request_body`
   parses client bytes (phantoms only), `parse_mint` deserialises straight into `Zeroizing<String>` (contract 3 (e)
   copies item 2), and the SPIFFE claims parses carry no upstream credential. Reason: none of them holds a real
   upstream token in a plain `Value`. Follow-up: none, unless one of them starts to.
10. **A projection held open past finish (T-126.1-224, unchanged in kind, widened to `.agent.json`).** A held
    `.receipt.json` keeps the stale `Ran` bytes (fails the validity rule) and a held `.agent.json` survives; two
    fixed `nono_security` warnings mark it, both now asserted. Every other held/released state ends with a correct
    `Refused` projection (plan 126.1-66). Follow-up: none; consumers apply the validity rule.
11. **Legacy sink, non-agent sessions: other sessions' CLOSED segments are deletable (53 #3, unchanged; operator
    decision 2026-10-25 kept).** Each session's own live CLI segment (until the job is empty, plan 126.1-67) and the
    broker's own live segment (until its child's wait returns, plan 126.1-61) are held; closed ones are not. Also:
    the PTY broker arm is still NOT refused on a Legacy sink (non-agent only), measured live: without the hold the
    Low-IL child deleted and renamed its own live broker segment. Follow-up: the operator migrates the sink;
    optionally refuse the PTY arm on Legacy.
12. **WR-14 stays open, unchanged.** `NonoError::remediation()` still maps every `LayerAttestationFailed` to
    `ClearStaleLayerResidue`. Plan 126.1-58 added a named operator-render arm for `EnforcementReceiptEmitter`
    instead of changing the core mapping. Follow-up: the WR-14 decision itself (core remediation per layer).
13. **The D-04 degrade path logs the remedy inside ONE multi-line `tracing::warn!` record (R5-C-IN-12 remainder).**
    The block ends on the prose terminator, so it pastes, but a log viewer shows a multi-line record. Reason: the
    error is the record's last field by design (one record per degrade). Follow-up: none unless a log consumer
    needs one line per record.
14. **Expected-broker FAILED policy (item 3)** is a consumer-visible behaviour change, listed again here for the
    compatibility notes (plan-checker warning 6), together with: the distinct `LEGACY (...)` verdict and
    `provenance: legacy-unprotected`; mixed provenance FAILS; four sink-hint causes ending on a prose terminator;
    the `RequireReceipts` render line; Legacy warning once per sink path per process (the long-lived `nono-agentd`
    once per sink path per lifetime, a restart warns again); the broad-grant refusal; the reparse-point refusal;
    non-agent sessions that wrote a chain record now drain (terminate descendants) before release; the proxy's
    collision refusals, `expires_in` clamp, capture client-write audit and bounded reverse 502; `SINK_ENV_NAMES`
    refused as user-key sources.
15. **Operator-side: migrate the real `C:\ProgramData\nono\receipts` (53 #8, unchanged).** The real sink is
    `Legacy(Descriptor)` (read only). Until the operator runs the 12-line block on it, every agent session on this
    host is refused at step 2. The operator's call; no test or UAT writes there.
16. **Hold identity is shape plus session tail, not a file index (plan 126.1-67).** `MetadataExt::file_index` is
    unstable on Rust 1.82, and threading the gate's creating handle out would touch about twelve gate test call sites.
    A same-user unsandboxed substitute is out of the threat model; the sandboxed child cannot create in the sink.
    Follow-up: a file-ID compare once `file_index` is stable (or via `GetFileInformationByHandle` on both handles).
17. **`nono-agentd` tenant chain files are not covered (plan 52 carry-forward, unchanged).** No chain-file hold, the
    legacy-tolerant guard, an AppContainer child whose delete reach on a legacy sink was never probed. Reason: daemon
    tenants are not agent sessions (D-14). Follow-up: a live probe and, if needed, the same hold in the daemon.
18. **The order in which the OS closes the job handle and the chain-hold handle at process death is undefined
    (plan 126.1-67).** If the supervisor is ended during a console close, a job process that has not yet died is not
    ordered against the hold release. For agent sessions the handler has already terminated and drained the job
    (0.5 s bound); non-agent sessions install no close handler. Follow-up: none practical (OS behaviour).
19. **Line-anchored structural cuts that remain (plan 126.1-69 carry-forward).** Exactly these, at 36a51111:
    `full.find("\n#[cfg(test)]")` at `crates/nono-proxy/tests/spiffe_integration.rs:196`;
    `split("#[cfg(test)]\nmod tests")` at `crates/nono-cli/src/proxy_runtime.rs:2336`;
    `split("#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod tests")` at `execution_runtime.rs:1175`;
    `split("\n#[cfg(test)]\nmod tests")` at `dynamic_tokens.rs:2218` and `:2424`; and
    `split("\n#[cfg(test)]\nmod tests {")` at `capability_ext.rs:4015`. Reason they were left: they are anchored to a
    line start (and most to the test-module header), which a doc comment cannot match (the round-6 defect class was a
    doc comment's `#[cfg(test)]` text ending the scan). Residual:
    an EARLIER top-level `#[cfg(test)]` item ends the scan early (blind below it), and production code below the test
    module is not scanned. Follow-up: route them through `cfg_test_regions::production_code` (CLI) and one shared,
    lexer-based helper for the proxy.
20. **Verify does not check** hard-link counts, `EntryPath::Broker` on broker records, or the in-record `session_id`
    against the file name (plan 126.1-62). A whole session planted under an unused id by another account verifies as
    protected with that account's writer SID (printed). Follow-up: the in-record `session_id` check is cheap.
21. **Gate footprint on the real sink (this round, plan 126.1-71 Task 2).** Read-only deep snapshot
    (`Get-SinkSnapshot`, the r6 harness's own function) of `C:\ProgramData\nono\receipts`: BEFORE the gate
    `sha256=9098843b1e19f1a0f04f33f345f7267138aaa8df238f6aa820f5af6b0b32f490 entries=610` (identical to plan
    126.1-70's); AFTER three gate passes
    `sha256=ecdc77c30c06cbd27ba2657dc4d556f557f4625df9e02bd1076e30f12e19a147 entries=627`. Diff: 17 new top-level
    `<sid>.jsonl` chain files written by the gate's test binaries (by design, `resolve_sink_dir` refuses relocation);
    ONE new root DENY ACE `(D;;0x1301bf;;;S-1-5-117-2691161004-15442-18867-1728545848)` for a session SID that no
    longer exists (the known leaked dead-SID ACE class, deferred 21 #2 / 34 #3; consistent with the first workspace
    sweep being cut by its 5400 s timeout, which kills test processes before their guard reverts); root mtime
    changed. No existing entry changed (length, timestamp, content hash and descriptor hash all equal) and the
    mandatory labels are unchanged. Follow-up: none beyond the existing dead-SID cleanup item; the gate is never run
    concurrently with a UAT phase.

### New gate findings fixed in plan 126.1-71 (recorded, not waved through)

28. **`layer_registry_selfcheck::every_marker_carrying_source_file_is_in_marker_sources` failed** on a plan-58
    test comment in `crates/nono-cli/src/main.rs` (`// The core mapping is unchanged (WR-14 OPEN: not decided
    there).`): any tracked `src/*.rs` line carrying both `OPEN` and a finding id is read as a deferral marker that
    needs a ledger row. It is a cross-reference, not a marker; reworded (b9bbd059). Plans 58-70 never ran this
    integration test (their gates ran `--bin nono` only); perturbation: putting `OPEN` back fails it again.
29. **`receipt_schema_producers::every_receipt_construction_uses_the_schema_constant` failed** on plan 62's test
    helper `receipt_with` (`EnforcementReceipt { token_arm, entry_path, ..sample_receipt(..) }`, no
    `schema_version`). Fixed by naming `nono::RECEIPT_SCHEMA_VERSION` explicitly (2dfc77a8); the
    `SCHEMA1-COMPAT-FIXTURE` exemption was not used because this is not a schema-1 fixture. Perturbation: removing
    the line fails it again.
30. **The full `cargo test --workspace --all-targets --no-fail-fast` sweep exceeds 90 minutes on this host**
    (`env_vars.rs` alone 2685 s, CPU-bound nono supervisors re-propagating DACLs over the build tree, deferred 21 #1;
    `profile_drafts_test` 2063 s, the known console-input stall). The plan-71 sweep was cut by its 5400 s timeout
    at `profile_validate_strict`; the remaining targets were run explicitly. Follow-up: give the sweep a per-binary
    timeout, or run `env_vars` and `profile_drafts_test` separately.

### Upstream-relevant finding (disclosure held)

22. **Capture backstop path-collision bypass in shipped code (plan 126.1-63, 0d61e08a).** The old
    `reject_unrewritten_token_fields` built string paths, so three response shapes passed it with a real token left
    unrewritten: a dotted key (`"a.b"` vs nested `a`,`b`), an array element vs a key named `list[0]`, and an EMPTY key.
    The empty-key shape, `{"access_token":"P","":{"access_token":"REAL"}}`, worked against the DEFAULT `access_token`
    capture configuration: the proxy forwarded `REAL` to the sandboxed child unrewritten. Fixed in the fork (borrowed
    key stack, empty components never match; tests `backstop_*_collision_denied`). If the upstream project carries
    the same string-path backstop, it is affected. **The push hold for GHSA-9r8q stays in force; do not publish this
    analysis (`.planning/` is public on push) until the operator decides on disclosure.** Follow-up (operator):
    check upstream's `capture.rs` and decide whether to report it privately alongside GHSA-9r8q.

### Records

23. **Plan 126.1-65: the `config.rs` WR-01 `Url::parse` allowlist entry was reviewed and confirmed by the
    orchestrator.** Its one production parse is in `forward_path_matches_policy`: it parses the CONFIGURED
    `route_upstream` (not request input) and returns `false` (fail closed) on a parse error; its one production
    caller is `resolve_upstream_target`. The whole-file production scan exposed it; it is not a new ungated upstream
    parse.
24. **Plans 126.1-66/67: the console-close budget.** `CLOSE_PATH_BOUNDED_WAITS_MILLIS` = 500 (drain) + 3000 (revoke
    cap) + 500 (join margin) + 400 (stale retry, 2 x 4 x 50 ms) = 4400 ms, and a compile-time assert requires
    4400 + `CLOSE_PATH_MIN_SLACK_MILLIS` (500) < 5000 (OS deadline); actual slack 600 ms. Hold identity = protected
    shape + session tail through the held handle. Drain-before-release: `release_session_guards` drains whenever a
    record hold OR a chain hold is present, non-agent sessions included, and the drain runs on the main thread, off
    the close handler's clock. Teardown cost measured: median 34 µs per release on an empty job (30 µs before),
    whole-launch median 137.1 ms (134.7 ms before); worst case `JOB_DRAIN_BOUND` = 5 s.
25. **Plan 126.1-68: 20 structs destructured exhaustively in `check_self_contained`** (Profile, ProfileMeta,
    SecurityConfig, NetworkConfig, CustomCredentialDef, DiagnosticsConfig, DiagnosticsRedaction, LinuxConfig,
    SecretsConfig, EnvironmentConfig, WorkdirConfig, RollbackConfig, OpenUrlConfig, CapabilitiesConfig, AipcConfig,
    CommandsConfig, SessionHooks, HooksConfig, FilesystemConfig, PolicyPatchConfig); SessionHook and HookConfig are
    refused wholesale. **Watch items (not covered):** `SystemRoot`/`windir` are read on the agent `nono run` path
    and were not audited for printed text (in neither `TEMPLATE_ENV_NAMES` nor `SINK_ENV_NAMES`); a future
    supervisor `cmd://` capture path absorbed from upstream would let `CustomCredentialDef.credential_key` run host
    code and would NOT fail to compile (no field is added) - revisit its (d) class then. Credential-manager schemes
    (`op://`, `bw://`, `apple-password://`) run only a fixed binary; whether that is acceptable while the user key is
    in the supervisor environment is an operator call.
26. **8.3 CI runners (plan 126.1-57).** Every sink path is brought to long form before the no-follow walk; not yet
    observed on a real GitHub runner with an 8.3 `%TEMP%`. Follow-up: watch the first Windows CI run.
27. **Load-sensitive tests.** `output::tests::attestation_downgrade_banner_cold_vs_warm_dedup_marker_latency`
    (timing) and `receipt_sink::tests::writer_holds_sink_and_parent` (post-drop rename denied once under full-suite
    load, likely the EDR; plan 126.1-69 added a bounded retry on the post-drop renames only). A failure of the
    latter now means the while-held check or 5 denials, both real signals.
