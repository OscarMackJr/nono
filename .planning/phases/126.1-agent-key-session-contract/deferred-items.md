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
7. **Message cosmetics found while writing the contract.** Two string literals added in this round embed a long
   run of spaces from a line-continuation slip: the proxy refusal `"a route credential carries the agent session's
   user key; refusing to start                  the session proxy ..."` (`crates/nono-proxy/src/session_route.rs`,
   `refuse_user_key_credentials`) and a `warn!` text in `launch.rs` ("its                              receipt
   projection is missing"). The contract states the exception; fix is to replace the literal gap with a single
   space (or `concat!`). No test pins either text.
