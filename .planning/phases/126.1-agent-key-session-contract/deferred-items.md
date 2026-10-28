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
6. **Teardown residuals (plan 42; accepted). The `run_lock` part is SUPERSEDED by plan 126.1-84** (bounded at 4.5 s after a
   close event, both lock orders counted; "From plan 126.1-88"). Original: the console handler waits on `run_lock` outside the 4 s close-event budget;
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
8. **RESOLVED by the operator on 2026-10-26 (ae3aca3b; see 71 #15 and "From plan 126.1-88").** Original text:
   **Operator-side, not code: migrate the real `C:\ProgramData\nono\receipts`.** The operator host's real sink is Legacy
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
   session planted under an unused id, which verifies with the planter's writer SID; **corrected again by plan
   126.1-88 (R6-B-CR-01):** "a planted segment fails verify" was false for a SAME-USER Low-IL planter on a Legacy
   sink under the old Low label, which could create a protected-shape segment that verified; since plan 126.1-78 verify
   FAILS any segment carrying a label below Medium, proven end to end against a real Low-IL forgery, and since plan
   126.1-76 the Low-IL arms never run beside a non-Hardened sink); `nono-agentd` tenants are not agent sessions and their chain-file arm on a legacy sink is not covered and not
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
11. **RESOLVED for the Low-IL arms by plans 126.1-74 and 126.1-76; stays for the WriteRestricted arm as measured (see
    "From plan 126.1-88").** The PTY arm is refused beside every non-Hardened sink (W6), and under the Medium
    `NO_WRITE_UP` guard a Low-IL child's create, rename and delete were measured denied. Original text:
    **Legacy sink, non-agent sessions: other sessions' CLOSED segments are deletable (53 #3, unchanged; operator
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
15. **RESOLVED by the operator on 2026-10-26 (ae3aca3b).** The operator ran the 12-line block on the real sink from an
    elevated PowerShell; `real_sink_verdict=Hardened(None)` (`126.1-UAT.md` "Operator action 2026-10-26"). Original
    text: **Operator-side: migrate the real `C:\ProgramData\nono\receipts` (53 #8, unchanged).** The real sink is
    `Legacy(Descriptor)` (read only). Until the operator runs the 12-line block on it, every agent session on this
    host is refused at step 2. The operator's call; no test or UAT writes there.
16. **Hold identity is shape plus session tail, not a file index (plan 126.1-67).** `MetadataExt::file_index` is
    unstable on Rust 1.82, and threading the gate's creating handle out would touch about twelve gate test call sites.
    A same-user unsandboxed substitute is out of the threat model; the sandboxed child cannot create in the sink.
    **Premise corrected by plan 126.1-88 (R6-B-CR-01):** "the sandboxed child cannot create in the sink" was measured
    for the WriteRestricted child only; the PTY arm's Low-IL child COULD create on a Legacy sink under the old Low
    label (plan 74 control `control_create=succeeded`). It now rests on: the Low-IL arms refused beside a non-Hardened
    sink (W6, plan 76); the Medium `NO_WRITE_UP` guard (Low-IL create measured denied, plan 74); WriteRestricted and
    AppContainer creates measured denied on the guarded and unguarded Legacy shapes (plans 46, 75); verify failing a
    Low-labelled segment (plan 78); and, since plan 126.1-77, a session-bound resume and broker hold.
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
20. **RESOLVED by plan 126.1-78 except hard links.** Verify now fails a record that names another session and a record
    whose entry path does not match the segment kind; hard-link counts are still not checked (T-126.1-305, accepted;
    "From plan 126.1-88"). Original text: **Verify does not check** hard-link counts, `EntryPath::Broker` on broker records, or the in-record `session_id`
    against the file name (plan 126.1-62). A whole session planted under an unused id by another account verifies as
    protected with that account's writer SID (printed). Follow-up: the in-record `session_id` check is cheap.
21. **Footprint statement SUPERSEDED by plan 126.1-88:** from plan 89 on, a change to the real tree's descriptors is a
    FAIL, not a footprint (the real sink is Hardened since 2026-10-26; the gate binaries' chain-file writes remain the
    known footprint). Original text: **Gate footprint on the real sink (this round, plan 126.1-71 Task 2).** Read-only deep snapshot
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
24. **Plans 126.1-66/67: the console-close budget (SUPERSEDED by plan 126.1-84: HANDLER-FIRST 4000 ms and MAIN-FIRST 3560 ms,
    each plus 500 ms slack; the constants below are gone).** `CLOSE_PATH_BOUNDED_WAITS_MILLIS` = 500 (drain) + 3000 (revoke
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

## From plan 126.1-88 (2026-10-27)

Residuals and decisions left by the round-7 gap closure (plans 126.1-72 to 126.1-87) of the round-6 review. Each is
stated, with the same reason and from its measurement, in `proj/AGENT-KEY-SESSION-CONTRACT.md` (sections 1, 3 (e),
4, 5, 6.4 "Receipt sink", 8 and the compatibility notes). Each has a reason and a follow-up. Outcomes only the operator
can show are left to the plan-89 UAT and worded that way. The real sink `C:\ProgramData\nono\receipts` is Hardened
since the operator migrated it on 2026-10-26 (`ae3aca3b`); nothing below assumes it is Legacy.

### Status changes to earlier items

1. **71 #15 (migrate the real sink) RESOLVED by the operator, `ae3aca3b`.** `real_sink_verdict=Hardened(None)`,
   re-read by plans 74 to 87. 53 #8 is resolved with it.
2. **71 #11 RESOLVED for the Low-IL arms;** it stays for the WriteRestricted arm (item 12 below).
3. **71 #16's premise corrected** (the Low-IL child could create under the old Low label; see 71 #16).
4. **71 #20 RESOLVED except hard links** (plan 78: record-session and entry-path rules; item 13 below).
5. **71 #21's footprint statement superseded:** from plan 89 on, a change to the real tree's descriptors is a FAIL, not
   a footprint. The gate binaries' chain-file writes remain the known footprint.
6. **53 #9's correction corrected again** (a same-user Low-IL planter; see 53 #9).
7. **44 #6 and 71 #24 superseded for the close path** by plan 84 (item 17 below).
8. **Correction to the fifth run's record (`126.1-UAT.md`, 2026-10-26, R6-C-WR-04):** its `real_sink_untouched` PASS
   (`ecdc77c3...`, 627 entries) covered only the classes the plan-70 snapshot saw: owner and DACL, labels, length,
   `LastWriteTimeUtc`, content and descriptor hashes of `nono\receipts`. It could not see alternate data streams,
   attributes, the group SID, hard links, unreadable entries or link targets, and it did not cover `nono\` or
   `nono\profiles`. The plan-86 library snapshots the whole `C:\ProgramData\nono` with those classes (682 entries, 0
   unreadable at plan 87). Follow-up: none; the plan-89 UAT uses the library.

### Decisions (each with its reason)

9. **W6 (operator decision): the Low-IL arms (`BrokerLaunch` PTY, `LowIlPrimary`) are refused beside ANY sink that is
   not Hardened** (plan 76), fail-closed and whatever `RequireReceipts` says, at the Gate stage before resume. The
   broker decides from its held verdict BEFORE the `Ran` write and, beside a non-Hardened sink, writes `Refused`, never
   `Ran`, then terminates the child. No corrective `Refused` record is written for a Gate-stage refusal of a non-agent
   session (`post_spawn_refusal_owed` is false for the Gate stage; the refusal is the returned error). Reason: such a
   child is an integrity-level subject only, so on a Legacy sink the label is its sole barrier, and an unclassifiable
   sink gives no barrier the supervisor can state. It supersedes the unattended default "PTY arm refused only when the
   sink guard fails". Cost on this host: none (`decision_ok=true` for both arms on the Hardened real sink). Follow-up:
   none.
10. **The Medium `NO_WRITE_UP` label kept as depth** on Legacy sinks (plan 74), with a read-back through the held
    handle. Reason: it is the explicit form of the implicit label, it closes the Low-IL creator measured live (create,
    rename and delete denied), and it costs nothing on the arms that still run there. Follow-up: none.
11. **W13: the unguarded write KEPT, not narrowed** (plan 75). On `Legacy(ForeignOwner)` / `Legacy(UntrustedAncestor)`
    sinks whose labels pass, non-agent receipts are written with no descriptor write and the LegacyUnguarded warning.
    Reason: every WriteRestricted and AppContainer attempt (create, append, delete, sink DACL write, sink rename) was
    measured denied on that shape with positive controls; the old guard always failed there and wrote no receipt.
    Follow-up: the plan-89 UAT rows (d) foreign-owner and (e) fresh-host ProgramData prove the write path on real trees;
    row (d) runs no confined child.
12. **The stricter label rule** (plan 73): every label ACE, whatever its flags, must be at least Medium and carry
    `NO_WRITE_UP`; no inherit-only or inheritable exemption. Reason: an inheritable label reaches every chain file as
    an effective label (premise 4), and no legitimate sink label lacks `NO_WRITE_UP`. Follow-up: none.
13. **A shared case table instead of one shared lexer** for the three `#[cfg(test)]` classifiers (plans 82, 83).
    Reason: the CLI and the proxy are separate crates and the proxy cannot depend on CLI code; the rule as data
    (`crates/nono-cli/src/cfg_test_region_cases.txt`, 24 cases) is enforced in all three. Follow-up: add a case for any
    new shape.
14. **The drop-guard design** (plan 80): `AuditOnDrop`, with `Drop` the single emit point, at the four sites whose
    status is known only at the first chunk; record-first at the capture relay, CONNECT and external. Reason: it covers
    completion, every early return and cancellation with one emit; a `finish()` would reintroduce a path that skips it.
    Follow-up: none.
15. **The frozen-legacy shape recognised narrowly** (plan 78 orchestrator addendum): exactly the operator's
    `/inheritance:d` freeze shape is LEGACY, never protected. Reason: our own remedy had turned 379 of 421 real sessions
    foreign; a superset rule would weaken the foreign class. Measured after: 0 foreign, 354 legacy-unprotected, 43
    protected, 25 MISSING-broker (unchanged since plan 62). Follow-up: the 25 MISSING-broker sessions stay an operator
    investigation (71 #3).
16. **The r5 and r6 UAT harnesses retired** (plan 86): stubs that exit 3 and point at `scripts/uat-126.1-r7-sink.ps1`.
    Reason: their snapshot was blind to whole classes, their base guard compared spellings, and their elevated text
    used unvalidated paths (R6-C-WR-04/05/06); the shared library replaces all three. Follow-up: none.

### Residuals (accepted unless stated)

17. **Console close bounds (plan 84).** HANDLER-FIRST 4000 ms and MAIN-FIRST 3560 ms, each with 500 ms slack under the
    5000 ms OS deadline, both compile-time asserts; the handler gives up on `run_lock` at 4.5 s after the event without
    revoking. The four remaining plain lock waits (registration slot, `ctx.target`, `ctx.refusal_emitter`,
    `ctx.refused_projection`) are brief by construction. Residual (T-126.1-321): the emitter's and `.end.json`'s I/O
    have no bound of their own and are covered only by the slack; an overrun ends the process mid-write and the key TTL
    is the backstop. Follow-up: none unless an overrun is observed.
18. **WriteRestricted on a Legacy sink (53 #3 / 71 #11 remainder, as measured).** A WriteRestricted child can still
    delete other sessions' CLOSED chain files on a guarded Legacy sink (FILE_DELETE_CHILD; the restricted pass does not
    check DELETE; the Medium label does not apply to a Medium-IL child). Own live segments are held until the job is
    empty. Follow-up: the operator migrates any Legacy sink.
19. **Broker segment hold ends at the broker's DIRECT child (W3).** Descendants keep running in the job until the CLI
    drains. Under the Medium guard a Low-IL child was measured unable to delete even an unheld segment
    (`foreign_delete_succeeded=false`, plan 74); where a closed broker segment is deleted anyway, verify FAILS the
    missing expected segment. Follow-up: hold until the job is empty, if ever needed.
20. **Unguarded Legacy sinks:** the owner of the sink or of the failing ancestor can rename or delete records there
    (owner-rename control measured). Stated in the LegacyUnguarded hint. Follow-up: the operator migrates the sink.
21. **Hard links to chain files (T-126.1-305).** Not a reparse point, not refused, not counted by verify. Creating one
    needs `FILE_WRITE_ATTRIBUTES` on the target, which the chain-file DACL grants to no non-trusted principal. Not
    probed live. Follow-up: a link-count check in verify if it ever matters.
22. **A single other user owning an uncapped Legacy sink** is warned, not refused (R6-B-IN-02 second half). Follow-up:
    optionally refuse a non-current-user uncapped owner for other users' sessions.
23. **`create_dir_all` can create a missing PARENT through a link above it** before the no-follow parent check refuses
    the sink (plan 74). No sink or record is created there. Follow-up: a no-follow create of each missing component.
24. **Ordering operators between digests (T-126.1-314, accepted, plan 81).** Not in the 16 forbidden forms; they cannot
    be told apart lexically from legitimate comparisons. Behaviour tests are primary. Follow-up: none.
25. **Payload-scan class limits (plan 83).** `Display` / `.to_string()` / `format!` on a `Value`, a type-inferred
    `parse()`, aliases and non-serde mechanisms are outside the lexical scan. Follow-up: none; behaviour tests carry
    them.
26. **Classifier limits (plans 82, 83).** The CLI does not handle a multi-line attribute whose last line carries the
    item (add a table case to drive it); a proxy gated multi-line statement whose first line balances without `;`
    closes early (safe direction). The line-anchored cuts of 71 #19 are unchanged. Follow-up: 71 #19.
27. **Sibling-directory reads in packaged crates (plans 81, 83).** `compare_forms_parity` and the two proxy case-table
    tests read files from `../nono-cli/src` at test time and FAIL loudly in a packaged proxy crate, by design. The
    release graph is unaffected. Follow-up: none.
28. **Time-guard limits (plan 81).** `time_arithmetic_checked_structurally` sees only `let` bindings initialised
    directly from `Instant::now()`; a helper, a field or a parameter is outside it. Follow-up: none; behaviour tests are
    primary.
29. **Exchange-record cancel windows outside the `AuditOnDrop` class (plan 80).** A cancellation during the forward
    upstream request write, inside `write_upstream_or_deny`, during the capture relay's upstream read before its record,
    or while draining the enterprise proxy's response headers leaves no allow and no deny record. The discovery test
    scans four files and does not follow aliased imports. Follow-up: a later sweep (a guard built earlier would
    double-log with the write-failure `log_denied`).
30. **Profile remedies (plan 79).** `/reset` without `/T` does not clear explicit ACEs on the parent's OTHER children
    (`profiles`, `nono-poc-root.pem`), and when the ProfileObject refusal is for the profile FILE the printed remedy is
    still the directory's, which is not proven to clear an explicit ACE on the file. Follow-up: a per-file
    `icacls '<file>' /reset` line in the next remedy plan. The profile-object remedy is now 4 lines with `/reset`; its
    elevated half is the plan-89 UAT's (block R7-P).
31. **Retained handles from before the real-sink migration.** As `126.1-UAT.md` states: a handle opened before
    2026-10-26 keeps its old rights until it closes. Follow-up: restart `nono-agentd` for a clean state.
32. **The `nono_security` Legacy warning text is stale on unguarded sinks.** `LEGACY_SINK_WARNING` (and the broker's
    `MIRROR_LEGACY_SINK_WARNING`) still say "applying the phase-118 guard" where the guard makes no write. It lives in
    code, so it is recorded here, not fixed (plan 88 changes no code). Follow-up: reword both mirrors and the
    `legacy_sink_warns_once_per_path` tests together.

### Deferred test and harness items

33. **`fresh_host_sink_unseamed` leaves an undeletable `%TEMP%\.tmpfresh*` on EVERY run** of `--bin nono`,
    `--bin nono-agentd` or a `receipt_sink::` selector (plan 75): its capped sink's chain file has no DELETE for the
    user. Follow-up: move it to `#[ignore]` (or a UAT step), or pre-create its parent so the sink is removable.
34. **`agent_hold_job_job_handle_owned` handle-reuse flake** (plan 84): it checks that a closed handle VALUE is
    invalid, and Windows reuses freed values under the parallel full run (failed once, passed 5/5 alone). Follow-up:
    compare with `CompareObjectHandles` (Windows 10+) against a second duplicate, or count the job's open handles.
35. **`broker_legacy_warns_once_per_path` flake, seen once** (plan 73, 1 of 9 full broker runs). Likely the tracing
    callsite-interest race; new Legacy-guard tests run under `capture_logs` (plan 74 hygiene). Follow-up: watch; apply
    the same `capture_logs` wrapping if it recurs.
36. **`template_env_names_cover_expand_vars` sees only literal names** (plan 85): a non-literal `env::var` in
    `expand_vars` would go unseen. Follow-up: switch it to `env_reads_strict`, as the sink test did.
37. **The r7 harness perturbation P1 was NOT run** (plan 87): the permission classifier blocked the Edit
    (`r7_sink_decision` made to accept everything) as "Security Weaken", and it was not routed around. The guard is
    covered by plan 86's P4 (the same decision as `r6_sink_decision`) and by the live refusal of the 8.3 spelling
    `C:\PROGRA~3\nono\...`. Follow-up: plan 89's audit records it as unproven by perturbation; run it in a session that
    permits the Edit if the operator wants it.

### Operator UAT items (plan 89)

38. To be proven by the plan-89 UAT, not yet measured: R7-S (FILE-symlink refusal on a host where only an administrator
    creates symlinks; this host lets the user create them, and the non-elevated run was green), R7-A (the 13-line block
    with the parent `/reset` from an explicit foreign ACE, owner Administrators), R7-P (profile-folder `/reset`), and
    the plan-75 foreign-owner (d) and fresh-host (e) rows. Run order: prepare `-WhatIfPaths`, prepare, elevated
    R7-A/R7-P/R7-B/R7-S, verify, elevated R7-Z, cleanup.

### Gate footprint and gate findings (plan 89, 2026-10-27)

39. Round-7 gate footprint on the real (Hardened) tree. A read-only deep snapshot of `C:\ProgramData\nono` was taken
    with the plan-86 library (`Get-SinkSnapshot` / `Compare-SinkSnapshot`) before and after the full plan-89 gate:
    - before: sha256 `fc3375cb4d606f3b15411f351139e5796615f50116f59d3e49fa389cdfa4ecdd`, 685 entries, 0 unreadable;
    - after: sha256 `8bf844f1f129da8892c91fd6e161cd2c9c5f8d00840bffb2e74030d0ff7b6ad8`, 705 entries, 0 unreadable.

    The library verdict is FAIL on presence only. The differences are:
    - 18 new top-level `receipts\<sid>.jsonl` chain files, written by the gate's test binaries;
    - 1 new session directory, `receipts\8183199a5fff8ff8`, holding `8183199a5fff8ff8.receipt.json`, a `DirectCli`
      `Refused` projection. It was created at 08:32:35Z, while `agent_session_cli` ran, by the control run of
      `agent_cli_dry_run_exits_zero_and_never_loads_the_user_key`. That test's doc records this footprint (plan 20,
      B-WR-03). The before-snapshot already held 61 such session directories, so this is the known class: a session
      directory with its projection, not only chain files;
    - the `receipts` directory's own LastWriteTimeUtc.

    The following are unchanged:
    - the root line and root SDDL (`O:BAG:DUD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICIIO;GA;;;CO)(A;OICI;0x1200a9;;;BU)(A;CI;DCLCRPCR;;;BU)`);
    - the sink's own owner+group+DACL+label SDDL hash
      (`c70f4dd4de4d94e04170f1511f8fefd9e65dde53b273aa7573ae7cb00bc3798e`), its attributes and its streams;
    - every one of the 685 existing entries (no field differs).

    So no descriptor changed. This supersedes the plan-89 must-have wording "the only expected difference is new chain
    files": the projection directory of the `agent_session_cli` control run is the same documented footprint.
40. Gate runtime: `profile_drafts_test` took 11718 s (3 h 15 min) for 19 passed, and `env_vars` took 2661 s. The
    plan-71 estimate (2063 s for `profile_drafts_test`) was exceeded about 5.7x on this host. Neither was killed; both
    ran without a timeout. Follow-up: find out why `profile_drafts_test` stalls (a console-input or network wait).
41. Host tool policy: `powershell -ExecutionPolicy Bypass` was denied by the session's permission classifier
    ("Security Weaken"). Plan 89 ran every PowerShell step without `-ExecutionPolicy Bypass`, and each ran under the
    host's effective policy. The operator steps keep `-NoProfile -File` (the form plan 89's UAT task gives); add
    `-ExecutionPolicy Bypass` only if the operator's own policy refuses the scripts.
42. (plan 126.1-97) `cfg_test_regions::scan_production` tracks string state per line, so a `/*` inside a
    backslash-continued string literal (the continuation line starts mid-string) is read as an unterminated block
    comment, and `production_code_of_any` panics (WR-02). Hit by `dynamic_tokens.rs:391` (`worktrees/*/gitdir`) and
    `proxy_runtime.rs:97` (`/repos/*/issues`), plus `cfg_test_regions.rs`'s own fixtures. Plan 97's single-owner scan
    lists the three in `RAW_SCANNED` and scans their raw text (fail closed). Follow-up: carry string state across a
    trailing `\` in the scanner, then delete the two production rows.

## From plan 126.1-98 (round 8, 2026-10-27)

Decisions, residuals and one deferred review finding left by the round-8 gap closure (plans 126.1-90 to 126.1-97) of the
round-7 review. Each is stated in `proj/AGENT-KEY-SESSION-CONTRACT.md` (sections 1, 2, 3 (e), 4, 5, 6.4 "Receipt sink", 8
and the round-8 compatibility notes) by symbol only. Every measured value below is copied from a plan 90-97 SUMMARY. The
full gate, the 21-ID audit and the blocking operator UAT are plan 99.

### Deferred review findings

43. **R7-B-IN-03 DEFERRED (the broker's `unknown-session` fallback).** With an empty or not filename-safe
    `NONO_SESSION_ID`, `BrokerReceiptWriter` (`crates/nono-shell-broker/src/main.rs`) writes the shared
    `unknown-session.broker.jsonl`, and each record carries the RAW id, while the resume (`broker_resume_point`), the
    hold and verify compare against the raw id. Rationale for deferring:
    - it fails closed on every path: a second such session with a different raw id is refused on resume ("does not
      name this session"), so D-04 degrades and no broker receipt is written; `nono receipt verify unknown-session`
      FAILS with `FAILED (foreign record: a record names another session)`; the real session's primary then reports
      `MISSING (expected for token arm ...)`;
    - its input is CLI-controlled (review R7-B-IN-03), not child-controlled;
    - it is in a different crate (`nono-shell-broker`) and a different class from every round-8 fix.

    Follow-up: write NO broker receipt for an id that is not filename-safe (warn, D-04) instead of sharing a fallback
    segment. Contract: section 8, row "Shared `unknown-session.broker.jsonl`".

### Decisions (each with its reason)

44. **A verified session on a Legacy sink exits 2** (plan 90; `NonoError::ActionRequired`, expected
    `a Hardened receipt sink`, actual `Legacy (<reason>)`, `resolve_via` `SINK_HINT_POINTER`). Exit 0 needs every
    segment verified AND a Hardened sink; an unclassified sink exits 1 and no segment is read
    (`FAILED (not read: the sink could not be held and classified)`). Reason: a consumer that tests the exit code
    must not read a Legacy result as a Hardened pass, and a real failure must stay distinct from it. The
    `--allow-legacy-sink` alternative was rejected. Exit 2 also is clap's usage-error code, so consumers key on JSON
    `sink_hardened` plus the exit code; `nono receipt verify --help` says so (`RECEIPT_VERIFY_AFTER_HELP`, plan 97).
45. **The verify-time sink verdict is account-independent** (plan 90; reference `None`, the orchestrator's decision
    after plan check 1; `HeldVerdict::verify_verdict`, `verify_verdict_of`). Every user-owned capped sink is
    `Legacy(ForeignOwner)` for every verifier, its owner included, so a user-owned sink never verifies Hardened.
    Reason: the owner may hold a WRITE_DAC handle from before the OWNER RIGHTS cap (plan 54 premise 3), and owner ==
    writer is exactly that case, so a writer-relative rule would call a substituted session Hardened (perturbations P4
    and P4b of plan 90 made the user-owned sink read `Hardened`). `sink_owner_sid` and `session_writer_sid` are
    information only. A failing ancestor takes priority over a ForeignOwner leaf (`UntrustedAncestor`), which the
    untrusted-chain test requires. The real sink verifies Hardened: its owner is BA (read-only `icacls` of 2026-10-27,
    `O:BAD:PAI(A;;0x1200af;;;BU)(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)`, Medium `NW`).
46. **The r7 harness is amended in place** (plan 96, planner decision); there is no r8 file. Reason: the operator keeps
    one live harness, and its header now carries the round-8 paragraph and the paste order.
47. **The spanning real-tree compare is strict, with nono-agentd's presence recorded** (plan 96).
    `real_tree_untouched_since_prepare` FAILs on any field of any entry, a new or removed entry included, across every
    elevated block since prepare; the row prints `nono-agentd seen at prepare: <bool>` and prepare WARNs naming
    `liam/scripts/nono-reinstall.ps1 -Stop`. Reason: a writer between prepare and cleanup must FAIL the row, not be
    excused; `Invoke-UatSpanCheck` reports `OnlyNewReceipts` when a FAIL is only new `receipts\*.jsonl` entries plus the
    directory mtime, and the row still FAILs.
48. **`Directory.Delete` over `cmd rd`** in `Format-LinkSafeDelete` (plan 93). Reason: `Test-UatMetachar` refuses only
    `'`, `;`, backtick, `$`, CR and LF, so under `cmd /c` the characters `&`, `|`, `%`, `^` and `"` would be live. The
    line also unlinks every nested reparse point first, because the plan's bare `Directory.Delete(p, true)` failed
    non-elevated on a nested junction on both 5.1 and pwsh 7.6 (`Access to the path 'j' is denied.`, tree left,
    sentinel intact), and the walk re-checks each directory before enumerating it (f72b1991).
49. **One exchange guard per reverse site, passed `&mut`** (plan 91). Reason: a separate capture guard would need a
    second `write_upstream_or_deny` call, and the first-upstream-write anchor could not hold. `relay_response_with_capture`
    became `pub(crate)` because `AuditOnDrop` is `pub(crate)` (`private_interfaces`). `DropGuard` gained `status: bool`
    because `log_allowed` has no status parameter.
50. **No `\\?\` strip in `r6_sink_decision`** (plan 92). Reason: the verbatim rows are already refused through
    `nearest_existing_form` (an existing ancestor is canonicalized); no widening of the r6/r7 guard was made.
51. **The turbofish rule matches the path's LAST segment `Value`** and a glob anywhere in a `use serde_json..`
    statement counts as an import (plan 95). Reason: `.parse::<HeaderValue>()` is not a site, and a glob can only add a
    site, which an unknown-site comparison reports loudly.
52. **An enum is never a leaf** in `check_self_contained` (plan 97); neither `InjectMode` nor `CaptureResponseFieldKind`
    is `#[non_exhaustive]`, so the cross-crate exhaustive match works. **Unscannable files are read raw**
    (`RAW_SCANNED`, fail-closed) rather than skipped, and the exit codes are an `after_help` block so `-h` shows them.

### Residuals (accepted unless stated)

53. **R7-B-IN-01: the unguarded write rests on a time-of-check premise.** On `Legacy(ForeignOwner)` the leaf is judged
    to deny every confined child only when nono reads it; the owner can add an ACE afterwards, and `Unguarded` writes
    no DENY ACE to override it. Stated in the `legacy_guard_action` doc, the module doc and
    `LEGACY_UNGUARDED_CONSEQUENCE` (and the broker mirror). Follow-up (optional, deferred): re-read the sink DACL after
    the receipt is written and warn if it changed. Note: plan 90's SUMMARY also lists the `LegacyReason::ForeignOwner`
    doc as stating the premise; at `7466ad82` that doc states the account-independent verify reason instead. Follow-up:
    add the sentence there when the code is next touched.
54. **Token-endpoint contacts are outside the exchange-record class** (plan 91 scope statement, declared out of class by
    the plan and the orchestrator). `managed_auth.acquire` (the OAuth2 client-credentials fetch in
    `handle_reverse_proxy`'s credential step) and `spiffe_assertion.cache.get_or_refresh()` (in
    `handle_spiffe_assertion_credential`) precede the exchange, so a cancelled token acquisition is not recorded as an
    exchange. Follow-up: decide whether the acquisition itself needs its own audit event.
55. **The capture-cancel record shape differs by route** (plan 91, stated): a SPIFFE-route capture exchange cancelled
    during the buffered read records the site's `log_l7_request` (status 502, `spiffe_context`), not `log_allowed`; a
    non-SPIFFE capture exchange records `log_allowed` with no `capture_context`. Each is exactly one record. Follow-up:
    none.
56. **Item 29 narrowed, one window left** (plan 91): the external path while draining the enterprise proxy's response
    headers, before its `log_allowed`, still leaves no record on cancellation. Follow-up: as item 29.
57. **Same-user rewrite of the r7 state plus the pinned snapshot** (plan 96, T-126.1-358): both are in `%TEMP%`, so
    `real_tree_untouched_since_prepare` cannot see a same-user process rewriting both. Mitigation: prepare prints the
    pinned hash (`Note this hash; verify and cleanup print it again.`) and the operator compares it across phases
    (plan 99 step).
58. **A host without 8.3 names:** r7 row (2a) is SKIPPED (WARN) there and the 8.3 spelling is not proven on that host.
    This host has short names: `r5_root_decision_refuses_real_nono` printed
    `r5_root_decision row=short refused=true path=C:\PROGRA~3\nono` (plan 92). Follow-up: none; the row says SKIPPED.
59. **Plan 93 mechanisms not RED or not measured on this host:**
    - P-a (the round-7 `Remove-Item -Recurse -Force -LiteralPath`) did NOT make D1 or D1b RED on 5.1 or pwsh (this
      host's `Remove-Item` did not traverse); the traversal proof is P-a2 (a hand-written traversing delete: D1
      `keep.txt DELETED`, D1b junction and, under pwsh, symlink sentinels DELETED). D2 went RED under P-a;
    - P-b went RED on the message only (`stop: ...\d2-R2 became a reparse point`), because the walk's second reparse
      check still refused; P-b' (both checks dropped) went RED;
    - elevated `DeleteVolumeMountPoint` behaviour was not measured (the unlink walk makes the line independent of it);
      elevated D rows stay an operator check;
    - the symlink half of D1b ran only under pwsh 7.6.7 (`symlink_privilege=false` under 5.1 here);
    - the FULL self-test under pwsh was never run (the permission classifier denied it; `-Only D` ran under both);
    - `-SelfTestSpan` ran only under Windows PowerShell 5.1 (plan 96).
    Follow-up: plan 99 runs the elevated rows; the operator may run the full pwsh self-test.
60. **The real-tree pin, span and positive-control rows have no live run yet** (plan 96); their logic is proven only on
    the fake tree via `-SelfTestSpan` (P1 to P3 RED). Plan 99 is their first live run.
61. **The r7 planted row does not assert `exit=1` in the harness** (plan 96 deviation 5, plan 97 note). The Rust row
    `verify_e2e_low_il_planted_broker_segment` asserts `exit=1` and prints `sink_hardened=<b> exit=1`; the harness row
    still keys on `verified=false provenance="failed"`, which cannot be read as success. Follow-up: add `exit=1` to that
    row of `scripts/uat-126.1-r7-sink.ps1` if wanted.
62. **The creator of an auto-created (user-owned) sink now sees `legacy-sink`** (exit 2) for sessions that read
    `protected` and exited 0 before (plan 90). The writer path is unchanged. Follow-up: the administrator-built form.
63. **Scanner string state** (plan 95, plan 97): the line lexers carry no string state through a block comment
    (`/* " */`), and item 42 stands (a `/*` in a backslash-continued string). Follow-up: item 42.
64. **Load-sensitive flakes seen once in a full `--bin nono` run** (plan 90):
    `dynamic_tokens::tests::git_read_toplevel_returns_worktree_root_in_linked_worktree` and
    `output::tests::attestation_downgrade_banner_cold_vs_warm_dedup_marker_latency` failed once (2771 passed / 11
    failed / 32 ignored) and passed on a single re-run (2 passed). Neither touches the receipt files. Plans 91, 92, 95
    and 97 saw exactly baseline items 1-9. Follow-up: watch.
65. **`nono-shell-broker` tests do not build on this host** (aws-lc-sys needs NASM; BASELINE line 19, environmental;
    plan 90). Its mirrored texts were checked with a script and through the CLI-side `broker_sink_rule_matches_cli`.
    Follow-up: run the broker suite on a host with NASM (or CI).
66. **Operator row `verify_real_sink_hardened_readonly`** (`#[ignore]`, read-only; plan 90) was not run by any executor.
    It belongs on the plan-99 UAT list.

### Status changes to earlier items

67. **R6-C-IN-04 RESOLVED by plan 94:** the contract cites code by symbol only, and `contract_has_no_numeric_code_cites`
    (`crates/nono-cli/tests/contract_cites.rs`) fails on any numeric cite (326 converted, 0 unresolved; plan 98 ran it
    after every contract edit: 2 passed). R7-C-IN-05 is resolved with it.
68. **Item 39's footprint statement is now cross-referenced from the contract:** the plan-88 sentence "No test or UAT
    writes under `C:\ProgramData\nono`" is withdrawn as false and restated in section 8's real-sink migration row (no
    UAT step and no ignored live helper writes there by design; the non-ignored suite writes new entries only, a
    documented footprint; descriptors and existing entries unchanged, re-measured by plan 99's snapshot).
69. **Item 41:** the operator steps no longer pass `-ExecutionPolicy Bypass` by default; the r7 harness header says
    `Add -ExecutionPolicy Bypass only if your policy refuses the script.` (plan 96).
70. **Item 29 narrowed by plan 91** (item 56 above): the forward upstream write, the inside of `write_upstream_or_deny`
    and the capture relay's buffered read are now in the `AuditOnDrop` class.
71. **Item 26 updated by plan 95:** a proxy ITEM target closes at `;` only; a statement still closes at `;` or `,`.
72. **Item 21 / R7-B-IN-02:** the setup block's freeze note now states that freezing a hard-linked record also freezes
    the same file under its other names (plan 90; no command line changed). The link-count check stays the follow-up.
73. **Plan 94's "claims to re-check" resolved by plan 98:** the section-4 `is_session_route` wording corrected (the
    caller in `reverse.rs` sets `audit_path`); the `profile/agent.rs` refusal rows re-read at HEAD (every
    `validate_agent_config` and `normalize_service_fqdn` text confirmed; `user_key_refusal` and `validate_user_key`
    re-filed from `profile/mod.rs` to `profile/agent.rs`); the `server.rs` env-var rows re-read at HEAD (true; the
    `managed_loopback_upstream` setter corrected from `start` to `start_inner`).

### Gate footprint and gate findings (plan 99, 2026-10-28)

74. Round-8 gate footprint on the real (Hardened) tree. A read-only deep snapshot of `C:\ProgramData\nono` was taken
    with the plan-86 library (`Get-SinkSnapshot`, compared field by field through `Compare-SinkSnapshot` and
    `ConvertFrom-UatSnapshot`) before and after the full plan-99 gate:
    - before (2026-10-27T23:23:04Z): sha256 `1e0ceeda9e6df07d97408481fdf69d20715c9b622f2fa7bcbadabe92184f454e`, 725
      entries, 0 unreadable;
    - after (2026-10-28T14:34:22Z): sha256 `778c143b98d09648196189712f503492ae773ac0a7110d7878688b5038f793ea`, 745
      entries, 0 unreadable.

    The library verdict is FAIL on presence only; the plan-99 admission rule PASSES (21 admitted, 0 not admitted):
    - 18 new top-level `receipts\<sid>.jsonl` chain files, each a regular file (attrs 8224), `links=1`,
      `reparse=none`, one unnamed stream;
    - 1 new session directory `receipts\83dd689dec7b3397` (attrs 8208, `reparse=none`) holding
      `83dd689dec7b3397.receipt.json` (`links=1`, `reparse=none`, 896 bytes, stream sha256
      `62831988d6fa63b511dd42d6dde32609da4ea05f9dd8fa10ad166865cede89d0`), plus its chain file
      `receipts\83dd689dec7b3397.jsonl`: the item-39 class (the `agent_session_cli` control run's projection);
    - the `receipts` directory's own LastWriteTimeUtc (its sddl hash, attributes, links and streams unchanged).

    Unchanged: the root line and root SDDL
    (`O:BAG:DUD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICIIO;GA;;;CO)(A;OICI;0x1200a9;;;BU)(A;CI;DCLCRPCR;;;BU)`),
    the sink's own owner+group+DACL+label SDDL hash (`c70f4dd4de4d94e04170f1511f8fefd9e65dde53b273aa7573ae7cb00bc3798e`,
    equal to item 39's), and every one of the 725 existing entries (no field differs). Each new entry's stream hash is
    in the plan-99 SUMMARY. `nono-agentd.exe` (PID 4948) was running throughout; no entry it could have written is
    outside the admitted class. This re-measures the contract's section-8 real-sink row: the non-ignored suite adds
    new entries only and changes no descriptor or existing entry.
75. Gate runtime: `profile_drafts_test` took 50115 s (13 h 55 min) for 19 passed, run with stdin closed
    (`< /dev/null`), and `env_vars` took 3081 s (3 failed, the plan-53 shape). Item 40's 11718 s was exceeded
    about 4.3x. CORRECTION (orchestrator, 2026-10-28): `profile_drafts_test` was NOT a slow run. Its
    `nono profile promote myagent` child (PID 16044) stalled on console input from 2026-10-27 20:31 until the
    operator killed it at about 2026-10-28 10:27, the same stall as round 7 (plan 89). Closing stdin did not prevent
    it, so the prompt does not read only from stdin. Item 40's follow-up stands and is now urgent: the
    promote-declined test must not wait on the console when run non-interactively.
76. apple-darwin cross-target gate NOT RUN: `cargo-zigbuild clippy ...` exits 1 with `Error: Failed to find zig` /
    `cannot find binary path`; `zig` is not installed on this host (not on PATH, no WinGet link, no `ziglang` pip
    package). The checklist says an absent tool is not a PARTIAL->CI reason, but installing a package is outside an
    executor's auto-fix scope, so the gate is left OPEN for the operator: install zig 0.16.0 and re-run the
    apple-darwin gate. The linux-gnu gate ran (Docker started non-elevated, then stopped again) and exited 0.
77. The plan's `-ParseCheck -Extra scripts/uat-126.1-r7-sink.ps1 scripts/uat-126.1-req-end-25.ps1` form does not
    work under `powershell -File`: the second path binds to `-Only` positionally and the self-test exits 1 with
    `REFUSED: -Only accepts D only, not scripts/uat-126.1-req-end-25.ps1`. One `-Extra` per run works (plan 96 did
    the same); both passed (15 PASS, 0 FAIL each).
78. The plan's `rg -h "^review_findings"` prints ripgrep's help in rg 14.1.1 (`-h` is `--help`); the audit used
    `rg -I` (`--no-filename`).
79. Hygiene: `git diff 879c6262^ -- crates | rg "^\+.*allow\(dead_code"` prints 2 lines, both plan 90's item-scoped
    `#[allow(dead_code)]` on the verify-only `impl` blocks in `receipt_sink.rs` (shared by `#[path]` with nono-agentd).
    Plan 99's hygiene line requires empty output and CLAUDE.md says to avoid it. Left for the round-8 review.
