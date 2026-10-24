# Agent-Key Session Contract (nono Phase 126.1)

**Status:** Implemented on Windows; live real-popeye run outstanding (Liam gate 1)
**Phase:** 126.1 - Agent-Key Session Contract (NONO v0.4.1 sections 3-4, v0.4.2 sections 2-3, v0.4.3 sections 3-9)
**Date:** 2026-10-24 (corrected after plans 126.1-35 through 126.1-43, the round-3 gap closure; earlier corrections after plans 126.1-24 through 126.1-33 and, on 2026-10-23, 126.1-15 through 126.1-21; the first version was 2026-10-22)
**Audience:** the Liam owner (consumer, gate 1) and the spec owner (NONO v0.4.x)
**Verified against:** branch `milestone/v2.13-carryforward-closeout`, commit `88b65f2d` (the tree plan 126.1-44 corrects; it contains plans 126.1-35 through 126.1-43)

Every statement below was checked against the code at the cited `file:line` or against the named
test. Paths are relative to the repo root. `crates/nono-proxy` is the package `nono-sandbox-proxy`,
`crates/nono-cli` is `nono-sandbox-cli` (binary `nono`, no lib target), `crates/nono` is
`nono-sandbox`. Items marked `[ASSUMED An]` are not confirmed by their owner; see section 8.
Plan numbers such as `126.1-19` refer to the SUMMARY files under
`.planning/phases/126.1-agent-key-session-contract/`; each records the measurement or perturbation
proof behind the claim it is cited for.

**Line numbers.** Plans 126.1-24 through 126.1-33 changed `profile/mod.rs`, `profile/agent.rs`,
`launch.rs`, `agent_session.rs`, `agent_session_files.rs`, `server.rs`, `reverse.rs` and others, which
moved most `file:line` citations written before them. Citations introduced or re-checked by the
round-2 corrections (marked "round 2" or carrying a plan number 24 to 33) were re-checked against the
tree at the commit above. An older citation that does not land on the named symbol is stale: the
function and test names are authoritative, and `rg -n "fn <name>"` finds the current line.

Plan 126.1-44 (round 3) re-located every `file:line` citation in the files that plans 126.1-35 through
126.1-43 changed (`server.rs`, `reverse.rs`, `credential.rs`, `http_headers.rs`, `launch.rs`,
`agent_session.rs`, `profile/mod.rs`, `profile/agent_acl.rs`, `supervisor.rs`) by symbol name against
the commit above. Citations in files those plans did not change were not re-opened. The same rule
applies: the function and test names are authoritative.

---

## 1. What nono does per session

Command: `nono run --profile <agent profile> --purpose <purpose> -- <agent command>`
(`--purpose` is on `RunArgs`, `crates/nono-cli/src/cli.rs`). Windows only. The valid `--purpose`
values are exactly `servicing`, `origination`, `collections`, `analytics`, `marketing`,
`compliance-review` and `internal-support` (`PurposeId`, `crates/nono/src/receipt.rs:470-483`); the
match is exact and lowercase, so a wrong case or surrounding whitespace is refused (section 5).

`prepare_agent_launch` (`crates/nono-cli/src/exec_strategy_windows/agent_session.rs:1338`) runs these
steps in this order; no child process exists during any of them:

1. **Validate.** The profile `agent` block (`validate_agent_config`, `crates/nono-cli/src/profile/agent.rs:528`)
   and every `inject_on` FQDN, **including `gateway` when it is in `inject_on`**, against the final
   proxy allowlist (`validate_inject_allowlist`, `profile/agent.rs:616`, using the proxy's own
   `HostFilter` matcher). An empty allowlist is refused first, then any allow-all entry (a bare `*`;
   classifier `nono::net_filter::allow_entry_is_allow_all`, `crates/nono/src/net_filter.rs:418`;
   plan 126.1-26), and a malformed entry is an error, never "not allow-all" (section 3 (c) 3 and
   section 5). Before anything is minted both launch sites (`launch_runtime.rs:417`,
   `command_runtime.rs:203`, the real launch and `--dry-run`) also run
   `validate_agent_profile_location` (where the profile file may live, section 6.4) and
   `refuse_user_key_reuse` (section 2, plan 126.1-27). The agent block is honoured only from a local
   user profile, and only from the top level of the one file named (section 6.4). The file must also be
   self-contained: no `extends`, session hook, `hooks`, `packs`, dynamic token or non-built-in
   environment template. That is refused when the file is parsed, before anything else runs
   (`validate_agent_profile_self_contained`, `crates/nono-cli/src/profile/mod.rs:3824`; section 6.4).
2. **Create the per-session directory** `%PROGRAMDATA%\nono\receipts\<sid>\`. The sink directory is
   provisioned first (`provision_then_create`, test `agent_sink_provisioned_before_session_dir`, plan
   126.1-20), so the first session on a fresh host works. The directory is created atomically with a
   protected DACL (`SessionDir::create_in`, `crates/nono-cli/src/agent_session_files.rs:186`, core
   primitive `create_dir_with_protected_dacl`, `crates/nono/src/sandbox/windows.rs`); a pre-existing
   directory or junction is refused, and so is a directory that is not empty right after creation
   (`protected_dacl_create_dir_refuses_existing`).
3. **Mint.** Load the user key from the profile's credential URI into `Zeroizing` memory
   (`load_user_key`, `agent_session.rs:421`; only `env://` is accepted, section 6.4), derive the
   exchange base URL `https://<agent.services.gateway>` or take the HKLM override
   `HKLM\SOFTWARE\Policies\nono\AgentKeyExchangeUrl` (`exchange_base_url`, `agent_session.rs:270`,
   `crates/nono/src/machine_policy.rs:325`), and make exactly one exchange call
   (`AgentKeyClient::mint`, `crates/nono-proxy/src/agent_key.rs:434`: single attempt, no retry, no
   cache, redirects refused, 10 s timeout `agent_key.rs:37`, 64 KiB response cap `agent_key.rs:36`).
   The response is refused unless `principal_type == "agent"`, `agent_id` and `purpose` equal the
   request, and `on_behalf_of` is non-empty, is not the agent id (ASCII case-insensitive), and is not
   `agent` or `agent` followed by any non-alphanumeric byte after trimming and lower-casing
   (`check_response`, `agent_key.rs:176`; tests `agent_key_obo_refuses_agent_shapes`,
   `agent_key_obo_accepts_user_principals`); `key_id` must parse as a lowercase canonical UUID and
   `expires_at` must be RFC 3339, after now and no later than now + TTL + 60 s
   (`validate_minted`, `agent_session.rs:387`, `EXPIRY_SLACK_SECS`) [ASSUMED A10]. The mint
   response body, the deserialized key and the Authorization value are held in zeroizing buffers
   (tests `agent_key_zeroize_*`); the `HeaderValue` copy inside hyper cannot be zeroized from this
   crate and is an accepted residual (module doc of `agent_key.rs`). On a refusal after popeye already
   minted a key, nono revokes that key best effort before returning the error. A SHA-256 digest of the
   user key is taken once, before the key moves into the client (`UserKeyDigest`,
   `agent_session.rs:308`, `mint_agent_session`, `:447`; plan 126.1-28); it is kept in a `Zeroizing`
   buffer with a redacted `Debug` and is what the child-environment and proxy value checks compare
   against (section 2). The proxy's comparison is constant time (`token::constant_time_eq` in
   `CredentialStore::any_loaded_credential_has_digest`, `credential.rs:638`; tests
   `user_key_digest_constant_time` and the structural guard
   `user_key_digest_compare_is_constant_time_structurally`, which exists because a behavioural test
   cannot observe timing). The supervisor's own comparison of a child-environment value
   (`UserKeyDigest::matches`, `agent_session.rs:317`) is an ordinary array equality and is not
   constant time (section 2, residuals). On success the console control handler and the panic hook are installed
   (`install_ctrl_handler`, `agent_session.rs:1094`).
4. **Arm the revoke guard** with the session directory (`attach_session`, `agent_session.rs:914`). From
   here every early return drops the guard, which revokes, writes a `Refused` receipt if none exists
   yet (section 4), and writes `.end.json`.
5. **Start the proxy** with one injecting reverse route per `inject_on` service
   (`start_proxy_runtime_with_session`, `crates/nono-cli/src/proxy_runtime.rs`;
   `start_with_session_routes`, `crates/nono-proxy/src/session_route.rs:284`). The session proxy
   refuses an empty, allow-all or malformed allowlist (`validate_session_allowlist`,
   `session_route.rs:236`, called first at `:291`) and always runs a strict host filter (test
   `session_reach_session_proxy_forces_strict`). After the credential store is loaded and before the
   session key is installed or the accept loop starts, it refuses to start when any static route
   credential equals the user key (`refuse_user_key_credentials`, `session_route.rs:183`, called at
   `server.rs:789`; section 2).
6. **Build the child env and context** from the proxy's actual bound port, and record how many
   session routes were actually installed (`ProxyHandle::session_route_count`,
   `crates/nono-proxy/src/server.rs:136`).

**Token arm.** An agent child runs only on the `WriteRestricted` token arm. `resolve_spawn_arm`
(`crates/nono-cli/src/exec_strategy_windows/launch.rs:2008`), the only production caller of
`select_windows_token_arm`, refuses every arm not in `AGENT_SESSION_MEASURED_ARMS`
(`launch.rs:1971`, currently `[WriteRestricted]`, `arm_is_measured_for_agent` has no wildcard arm)
before any token or process exists, so `AppContainer`, `BrokerLaunch`, `BrokerLaunchNoPty` and `Null`
are refused for agent sessions (tests `agent_arm_*`, plan 126.1-18). Only the `WriteRestricted` arm
has been measured (section 6.2, section 7).

**Detached shapes.** `--detached`, the internal supervisor flag and the presence of
`NONO_DETACHED_LAUNCH` (any value) are all refused for an agent session, in `nono run` at both
resolution sites (`resolve_run_agent_launch`, `profile/agent.rs:216`) and in the foreground
before `run_detached_launch` spawns anything (`detach_preflight`,
`crates/nono-cli/src/app_runtime.rs:287`; tests `agent_detached_*`, plan 126.1-18). A profile that
cannot be resolved counts as an agent profile for that check (`profile_agent_status`, fail closed),
with ONE deferral (plan 126.1-24, R2-B-WR-03): a `ProfileNotFound` for a registry reference
(`is_registry_ref`) while auto-pull is allowed is deferred to the inner supervisor instead of refused,
so `nono run --detached --profile <ns/name>` for an uninstalled registry pack auto-pulls again. The
deferral cannot admit an agent session: a Registry-origin profile is never allowed to carry an agent
block (section 6.4), and the inner supervisor's detached shape refuses every agent profile. A bare name,
an explicit path, `--no-auto-pull` and every other error still fail closed (tests
`agent_detach_registry_uninstalled_deferred`, `agent_detach_registry_no_auto_pull_fails_closed`,
`agent_detach_bare_name_not_found_fails_closed`, `agent_detach_registry_other_error_fails_closed`,
`agent_detach_registry_agent_status_true_refused`).

Then the child is created suspended. Before `ResumeThread`, the attestation gate writes the chained
receipt record, `<sid>.receipt.json`, `<sid>.agent.json`, grants the child read on those two files,
seals the record set, runs the structural DACL check and takes the supervisor's record hold
(`write_agent_projections`, `launch.rs:2816`, order: grants, receipt, agent, `seal`,
`verify_record_dacls`, `hold_records`). Any failure there appends a corrective `Refused` chain record,
deletes `.agent.json`, rewrites `.receipt.json` as `Refused` (`reconcile_agent_projections`,
`launch.rs:2876`), and the suspended child is terminated. For an agent session a failed chain write
is itself a refusal, whatever `RequireReceipts` says (section 4).

**Every refusal after the process exists is one record with the real pid (R2-B-WR-02, plan
126.1-30).** The post-`CreateProcess` steps (job assignment, resource limits, attestation gate, record
hold hand-off, `ResumeThread`) run in `finish_spawned_child` (`launch.rs:4381`), which returns
`Err((stage, error))` and never emits or terminates by itself. The single `Err` arm,
`refuse_spawned_child` (`launch.rs:4451`), records the child's real pid on the session (plan
126.1-41), releases the containment hold (the one release that precedes the terminate; see the
lifetime paragraph below), chains one corrective `Refused` record carrying the child's real `pid`
and `token_arm` (`emit_post_spawn_refusal_in`, `:4493`), and terminates the suspended process. `post_spawn_refusal_owed` (`:4479`) says an agent
session is owed that record at every stage unless one is already chained. `pid = 0` stays reserved for
refusals before `CreateProcess`. A shared flag (`refused_chained`) tells the revoke guard a `Refused`
record really exists, so the guard emits its never-spawned receipt only when no record was chained
and the receipt is absent: exactly one `Refused` record per session. Tests:
`agent_refusal_truth_attest_err_real_pid`, `agent_refusal_truth_ran_write_err_real_pid`,
`agent_refusal_truth_gate_abort_not_duplicated`, `agent_refusal_truth_owed_rule`,
`agent_refusal_truth_never_spawned_stays_pid0`, `agent_refusal_truth_rewrite_fail_no_second_record`,
`agent_refusal_truth_single_dir_state`, `agent_refusal_truth_exit_discovery`. The session directory
state (granted and sealed flags) is one shared `Arc<Mutex<..>>` across all clones of `SessionDir`, so
the reconcile after the seal rewrites a projection that still passes `verify_record_dacls`.
**Residual (rewritten by plan 126.1-41, R3-B-WR-01):** if the corrective chain write itself fails
(broken sink), the "chained" flag stays unset and `reconcile_agent_projections` (`launch.rs:2876`)
removes `.receipt.json`, so the `Ran` projection written before the failure does not outlive the
refusal (`.agent.json` is deleted too). `refuse_spawned_child` and `emit_pre_gate_refusal_receipt_in`
(`launch.rs:3137`) store the child's real pid on the session (`post_spawn_pid`, an `Arc<AtomicU32>`
shared by the revoke context and `AgentSessionContext`). The revoke guard's fallback emitter, which
runs at finish when the directory has no receipt and no `Refused` record was chained, then writes a
`Refused` record that carries that real pid, with null process and job handles (every live census
row `Unconfirmed`) and no `token_arm`; it is no longer a pid-0 "never spawned" record. **If the sink
is still down when the session finishes, that write fails as well:** the chain's last record is then
the earlier `Ran` record, which is false (the child was terminated before it ran); `.end.json` is
written; neither `.receipt.json` nor `.agent.json` exists (section 4 table). Tests:
`agent_refusal_no_stale_ran_projection`, `agent_refusal_fallback_carries_real_pid`,
`agent_refusal_fallback_sink_still_down`, `agent_refusal_guard_passes_post_spawn_pid`, and the
discovery test `agent_refusal_truth_exit_discovery` (which now also asserts that
`refuse_spawned_child` records the pid before it emits anything).

**Revoke.** `finish_agent_session` runs after `execute_direct` and after `execute_supervised_runtime`
return, before the after-hook and `std::process::exit` (`crates/nono-cli/src/execution_runtime.rs:39`,
`:754`, `:856`; source-scan gate `agent_wiring_every_exit_site_follows_a_finish_call`). The revoke runs
at most once across `finish`, `Drop`, the console handler and the panic hook (`run_revoke_once`,
`agent_session.rs:701`), with a 4 s timeout (`agent_key.rs:38`), and writes `<sid>.end.json` with
`key_revoked` true or false (`write_end_record`, `agent_session.rs:798`). The console handler covers
`CTRL_C/BREAK/CLOSE/LOGOFF/SHUTDOWN` and returns FALSE so default termination still happens
(`ctrl_handler`, `agent_session.rs:1041`).

**Session guards outlive the job: released only after the job is empty, or, on a pre-resume refusal,
while the only process is still suspended (its primary thread never ran) (R2-B-CR-02, plan
126.1-29; R3-B-WR-03, R3-B-IN-01, R3-B-IN-02, plan 126.1-41).** The supervisor's record hold
(section 6.2) and the receipt-sink DENY ACE guard (`SinkSidGuard`, whose drop revokes the DENY ACE
for the session SID on the receipt sink) are both owned by the job's containment object
(`ProcessContainment`, `launch.rs`). `attach_record_hold` is called inside `spawn_windows_child`
before `ResumeThread` and `attach_sink_sid_guard` (`launch.rs:174`) right after the process handle
exists, so no instant exists in which a running job has no owner for either. The main child no
longer carries the sink guard (`WindowsSupervisedChild::Native` lost its `_sink_sid_guard` field),
so dropping the main child cannot lift the sink ACE while a grandchild that carries the session
token is still running. When the containment is dropped, `release_containment` (`launch.rs:205`)
calls `drain_job_then_release` (`launch.rs:137`): terminate the job, poll `ActiveProcesses` every
10 ms until it reports zero (`drain_job`, `launch.rs:105`; a failed query counts as not empty),
close the job handle, and only then drop the hold and, after it, the sink guard. The bound is
`JOB_DRAIN_BOUND` = 5 s (`launch.rs:40`). If the job has not emptied in 5 s both are deliberately
leaked (`mem::forget`): the record handles and the sink DENY ACE stay in place until the supervisor
exits, and a `nono_security` warning is logged. A session with no hold (a non-agent session) is
unchanged: the job handle is closed and the sink guard is dropped afterwards, with no terminate or
drain. A surviving grandchild that loops on deleting the records can therefore no longer outlive the
hold. Side effect: `execute_direct` / `execute_supervised` can take up to 5 s longer to return if the
job does not empty, and agent runs terminate surviving descendants when the main child exits.

**The one exception is the pre-resume refusal (R3-B-IN-01).** `refuse_spawned_child`
(`launch.rs:4451`) drops the record hold (`take_record_hold`) BEFORE it terminates the process,
because the corrective reconcile has to delete `.agent.json` and rewrite `.receipt.json`, and a held
handle blocks both. Every stage that reaches it (job assignment, resource limits, attestation gate,
hold hand-off, the resume itself) runs before a successful `ResumeThread`, so the only process is
still suspended: its primary thread never executed an instruction and no other process exists in the
job. The handler is deliberately not reordered; it is the wording that was wrong.

**`KILL_ON_JOB_CLOSE` is a backstop, not the guarantee (R3-B-IN-02).** For an agent session the
revoke context holds a duplicate of the job handle (`attach_job`, `agent_session.rs:611`) so that the
console handler and the panic hook can terminate and drain the job without taking a lock. Closing
the containment's own handle is therefore not the last close of the job object, and kill-on-close
does not fire at that point. What ends the processes is the explicit terminate that every drain path
issues first (`drain_job`). The duplicate is kept on purpose: the handlers read it lock-free (test
`agent_hold_job_job_handle_owned`), and closing it early would reopen the closed-or-reused-handle
race. Kill-on-close remains the backstop where every handle goes away together: a hard kill of the
supervisor, and a non-agent session (no duplicate).

Tests (plan 126.1-29): `agent_hold_job_drain_order`, `agent_hold_job_drain_timeout_keeps_hold`,
`agent_hold_job_drain_no_hold_unchanged`, `agent_hold_job_query_failure_counts_as_not_empty`,
`agent_hold_job_real_process`, `agent_hold_job_single_owner`. Plan 126.1-41 adds
`agent_hold_job_drain_order_with_sink_guard` (hold first, then sink guard),
`agent_hold_job_drain_timeout_keeps_sink_guard`, `agent_hold_job_no_hold_sink_guard_after_close`, and
extends `agent_hold_job_single_owner`: it scans for both `RecordHold` and `SinkSidGuard`, asserts that
neither appears in `supervisor.rs` and that both are in the `ProcessContainment` declaration, and
lists the `agent_daemon` tenant (`reap.rs`, `launch.rs`) as the only other `SinkSidGuard` owner (daemon
tenants are not agent-key sessions). Live: `agent_files_acl_live_grandchild` (a delete-looping `cmd`
grandchild started by the child; `heartbeats>=3 grandchild_delete_denied=true records_intact=true
last_chain_outcome=Ran`), run by `scripts/uat-126.1-req-end-25.ps1`. Since plan 126.1-42 (R3-B-IN-04)
the probe also has to show that the grandchild OUTLIVED the main child: the main child's last step
creates a `main_exit` marker, a sampler reads the job's process list while the real launch runs
(`QueryInformationJobObject`, the test-only `AgentKeySession::job_process_ids`), and
`heartbeats_after_main_exit` counts the samples that list a process which ran alongside the main
child after the main child (pid from the `Ran` receipt) is no longer listed. Each unit is one
liveness sample, not a file heartbeat (a file heartbeat landed in the 0 to 100 ms window between the
main child's exit and the supervisor's exit poll only about two runs in three). The measurement line
appends `main_exit_marker=<bool> heartbeats_after_main_exit=<n>` and the script requires
`main_exit_marker=true` and `>= 1`. The count proves survival past the main child's exit, not for how
long. The two live probes are serialised by a process-wide lock (`live_probe_serial`) because the
revoke slot is process-global. Unit test
`agent_files_acl_probe_counts_only_liveness_after_main_exit`.

**Console handler and panic hook drain the job first, and stay quiet on every thread (plan 126.1-29;
plan 126.1-42, R3-B-WR-02, R3-B-IN-03).** `attach_job` (`agent_session.rs:611`, reached through
`register_agent_job`, `launch.rs:247`, from both `execute_direct` and `execute_supervised`) gives the
session's revoke context a duplicated job handle; the call refuses an unregistered or different
session, so an agent run fails closed if its session is not registered. The console handler body
(`ctrl_event_body`, `agent_session.rs:1014`, called by `ctrl_handler`, `:1041`) and the panic hook
body (`panic_revoke_with`, `:1058`) terminate and drain that job (`drain_registered_job`, `:655`) and
only then revoke and write `.end.json`. They are quiet in the sense that no `tracing` event can reach
a writer lock on ANY thread they involve: the whole body, the refusal emitter included, runs under a
no-op dispatcher (`silenced`, `:214`); the revoke worker thread installs one inside its closure; and
the revoke's tokio runtime installs one on every thread it starts, the blocking pool that DNS
resolution uses included (`AgentKeyClient::revoke_blocking_quiet`, `crates/nono-proxy/src/agent_key.rs:518`,
`quiet_runtime`, `:548`). This does not depend on the global subscriber. A foreign `.end.json` is
quarantined silently, the `.foreign` file being the evidence. The wait for the revoke worker is a
channel `recv_timeout`, never a `join` (`run_off_runtime_bounded`, `:222`; `revoke_quiet_bounded`,
`:239`); a worker that does not answer in time is abandoned and the session is recorded
`key_revoked: false`.

**Teardown bounds (plan 126.1-42).** `ctrl_budget` (`agent_session.rs:159`) picks the budget:

| Trigger | Job drain | Revoke timeout | Worker wait margin | Worst case (excluding the `run_lock` wait below) |
|---|---|---|---|---|
| Panic hook | `TEARDOWN_DRAIN_BOUND` 2 s (`:109`) | client revoke timeout 4 s (`DEFAULT_REVOKE_TIMEOUT`, `agent_key.rs:38`) | `REVOKE_JOIN_MARGIN` 0.5 s (`:125`) | 2 + 4 + 0.5 = 6.5 s |
| `CTRL_C_EVENT`, `CTRL_BREAK_EVENT` (`FULL_BUDGET`, `:146`) | 2 s | 4 s | 0.5 s | 6.5 s |
| `CTRL_CLOSE_EVENT`, `CTRL_LOGOFF_EVENT`, `CTRL_SHUTDOWN_EVENT` (`CLOSE_BUDGET`, `:152`) | `CLOSE_EVENT_DRAIN_BOUND` 0.5 s (`:114`) | capped at `CLOSE_EVENT_REVOKE_CAP` 3 s (`:118`) | 0.5 s | 0.5 + 3 + 0.5 = 4 s |

The OS ends the process about 5 s after a close, logoff or shutdown handler starts; a
`const _: () = assert!(..)` in `agent_session.rs` pins drain + cap + margin below 5000 ms. The panic
hook is bounded even when the worker is stuck.

**Residuals of the teardown paths (plan 126.1-42; accepted unless stated).**

- The console handler waits on `run_lock` (`lock(&ctx.run_lock)` in `ctrl_event_body`). A normal-path
  revoke holds it for at most the 4 s revoke timeout. On a close event that wait is outside the 4 s
  budget above and can push past the OS's 5 s deadline in the rare case the main thread is
  mid-revoke. Unchanged since plan 126.1-29.
- The refusal emitter that the console path runs (it writes the post-mint `Refused` receipt when the
  session directory has none) has no bound of its own. It runs under the no-op dispatcher but does
  file I/O, after the revoke and before `.end.json`: a stuck emitter delays or prevents `.end.json`,
  not the revoke. Its log output on this path is now suppressed.
- A revoke worker abandoned at its bound may still complete its request after the handler returned.
  `.end.json` then says `key_revoked: false`, which is the conservative reading (the key may in fact
  have been revoked).
- Processes that a WriteRestricted child starts through a broker service, outside the job (COM, WMI,
  Task Scheduler), are neither drained nor ended by any of this: section 8.

Tests: `agent_hold_job_ctrl_terminates_first`, `agent_hold_job_panic_hook_terminates_first`,
`agent_hold_job_panic_hook_no_tracing` and `agent_hold_job_console_path_quiet` (each runs in a fresh
single-test child process because tracing callsite interest is process-global, installs a blocking
subscriber with `set_global_default`, starts a control thread that must stay blocked, and asserts the
revoke completed: the stub saw exactly one revoke and `.end.json` has `key_revoked: true`),
`agent_hold_job_quiet_worker_bounded`, `agent_hold_job_close_event_bounds`,
`agent_hold_job_close_event_drain_uses_close_bound`, `agent_hold_job_job_handle_owned`,
`agent_hold_job_attach_refuses_unregistered_session`; in `nono-proxy`
`agent_key_quiet_runtime_silences_blocking_pool`, `agent_key_quiet_revoke_reaches_stub_once`,
`agent_key_quiet_revoke_cap_bounds_the_timeout`.

**Panic revoke is best effort (B-WR-07, plan 126.1-20; reworded by plans 126.1-29 and 126.1-42).**
`install_panic_hook` (`agent_session.rs:1083`, its own `std::sync::Once`) chains a hook that calls
`panic_revoke` (`:1054`). The hook does not wait on a lock and takes no tracing writer lock on any
thread it involves (see above): it uses `try_lock` on the registration slot and on the revoke
serializer and returns at once if either is held (for example by the panicking thread itself).
**Its only waits are the job drain, bounded at 2 s, and the revoke worker, bounded at the 4 s revoke
timeout plus a 0.5 s margin through a channel `recv_timeout`; the hook returns within 6.5 s even
when the worker is stuck.** It runs the same at-most-once body, without the post-mint `Refused`
emitter. It covers a panic in any thread, including the proxy runtime threads (test
`agent_panic_hook_revokes_registered_session`). The console handler is different: it does wait on the
revoke serializer (`run_lock`), which another holder keeps for at most the 4 s revoke timeout.

**Not guaranteed.**

- A hard kill of the supervisor (TerminateProcess, crash without unwinding, power loss) runs none of
  the four triggers. The agent key then stays valid until its TTL expires; no `.end.json` is written;
  the record hold is lost with the process (only the job's kill-on-close remains, section 6.2; every
  handle closes with the supervisor, so it does fire). The sink guard's revoke does not run either, so
  the session SID's DENY ACE stays on the receipt sink and names a SID that no longer exists
  (`deferred-items.md`, leaked dead-SID ACEs).
- The panic hook leaves only TTL expiry when: a double panic occurs, the stack overflows (no hook
  runs), the process aborts directly (`process::abort`), or the panic happens while the registration
  slot or the revoke serializer is held (for example inside the revoke itself), because the hook does
  not wait on a lock. If the revoke worker does not answer within its bound the hook returns and
  `.end.json` records `key_revoked: false`.
- The panic hook skips the post-mint `Refused` emitter because that emitter logs through `tracing`.
  A panic before any receipt exists therefore leaves `.end.json` but no chained `Refused` record.
- After a drain timeout the revoke context's duplicate job handle keeps the job object alive (the
  terminate was already issued), and both the record hold and the receipt-sink DENY ACE stay in place
  until the supervisor exits.
- The console-handler path has not been fired by a real console event; it is covered by the unit test
  `agent_end_record_handler_path_uses_registered_ctx` and by `agent_hold_job_console_path_quiet` and the
  close-event bound tests, which call the handler body (`ctrl_event_body`) over a private slot.

---

## 2. Child environment

The child receives these variables (env block built by `build_child_env_from`,
`launch.rs:1046`; pinned end to end by `agent_record_e2e_child_env_keeps_proxy_vars_and_loopback_no_proxy`,
`crates/nono-cli/src/exec_strategy_windows/agent_e2e_tests.rs`):

| Variable | Value | Source |
|---|---|---|
| `NONO_RECEIPT_PATH` | `C:\ProgramData\nono\receipts\<sid>\<sid>.receipt.json`, plain drive form, absolute | `agent_session_files.rs:93` (`env_pairs`), `child_visible_path` (`agent_session.rs`) |
| `NONO_AGENT_RECORD_PATH` | `C:\ProgramData\nono\receipts\<sid>\<sid>.agent.json`, plain drive form, absolute | same |
| `NONO_SERVICE_<NAME>_URL` | `http://127.0.0.1:<port>/svc/<service_id>`, one per `inject_on` entry | `session_route.rs:90` |
| `NONO_PROXY_TOKEN` | the per-run proxy session token (64 hex chars) | `crates/nono-proxy/src/server.rs:283`; `test_proxy_env_vars` |
| `HTTP_PROXY`, `HTTPS_PROXY`, `http_proxy`, `https_proxy` | `http://nono:<session token>@127.0.0.1:<port>` | `server.rs:250`, `:278-284` |
| `NO_PROXY`, `no_proxy` | `localhost,127.0.0.1` plus any bypass hosts | `server.rs:252-274` |
| `NONO_NO_PROXY` | canonical form of the same bypass list | `server.rs:282` |
| `NODE_USE_ENV_PROXY` | `1` | `server.rs:297` |

**Exact form of the two record paths (B-IN-04, plan 126.1-22).** The supervisor canonicalizes the
session directory, which yields the verbatim form `\\?\C:\ProgramData\...`. The child is handed the
plain drive form `C:\ProgramData\nono\receipts\<sid>\<sid>.receipt.json` whenever the verbatim path is
a plain disk path (`\\?\X:\...`, not `\\?\UNC\...`, not a volume-GUID path) whose plain form is
shorter than 260 UTF-16 units (`MAX_PATH`). Any other path, including any path of 260 units or more, is
handed over verbatim, because stripping the prefix would make a long path unusable. Only the child's
copy is converted; the supervisor keeps using the canonical path. `%PROGRAMDATA%` must equal the OS
known-folder ProgramData root (section 7), normally `C:\ProgramData`. Tests:
`agent_record_env_plain_drive_form` (the rule, including the 259/260 boundary, UNC and volume-GUID),
`agent_record_e2e_*` (the real child env block carries the plain form).

**`NONO_SERVICE_<NAME>_URL` form (D-04, C1/C3).** `<NAME>` is the service id upper-cased; the URL is
`http://127.0.0.1:<port>` followed by `ServiceId::route_path()` (`crates/nono/src/receipt.rs:523-529`),
which is also the path the route is registered under (`route_key`, `session_route.rs:57-59`). There is
no trailing slash, userinfo, query or fragment. `<port>` equals `AgentSessionRecord.proxy_port` (C2;
`agent_record_e2e_c2_env_url_port_equals_record_proxy_port_and_c1_form`). For a proxy on port 50123:

| `inject_on` entry | Variable | Value |
|---|---|---|
| `gateway` | `NONO_SERVICE_GATEWAY_URL` | `http://127.0.0.1:50123/svc/gateway` |
| `hometown` | `NONO_SERVICE_HOMETOWN_URL` | `http://127.0.0.1:50123/svc/hometown` |
| `olive` | `NONO_SERVICE_OLIVE_URL` | `http://127.0.0.1:50123/svc/olive` |

**How Liam calls a service.** Send the request to the local route URL plus the upstream path, for
example `GET http://127.0.0.1:<port>/svc/hometown/<upstream path>`, with
`Authorization: Bearer <NONO_PROXY_TOKEN>` (the `Bearer ` prefix is optional, compared in constant
time; `validate_phantom_token`, `crates/nono-proxy/src/reverse.rs`). Never send a service key.
The proxy removes that header, injects `Authorization: Bearer <agent key>` [ASSUMED A2]
(`INJECT_HEADER`, `session_route.rs:38`; route construction `:62-80`) and forwards to `https://<service FQDN><upstream path>` on port 443,
verified against the system/webpki roots with exact hostname matching (D-03;
`session_route_upstream_hostname_mismatch_is_refused`). Proven at proxy-crate level by
`session_route_injects_agent_key_on_hometown` and `session_route_olive_carries_the_same_session_key`.
Responses observed by tests:

- wrong or missing session token: 401, nothing forwarded (`session_route_wrong_session_token_is_refused_and_not_forwarded`);
- key past `expires_at`: 401 with an empty body, nothing forwarded, never re-minted. The deadline is
  checked at lookup and again immediately before the credential is injected, so a request that was
  slow to arrive cannot carry an expired key (`deny_session_expired`, `reverse.rs:245`;
  `agent_key_injection_e2e_expired_key_is_401_and_never_reminted`,
  `session_route_expiry_recheck_at_injection`, plan 126.1-16);
- `/svc/<service>` for a service not in `inject_on`: the connection is closed with no response and
  nothing is forwarded (`agent_record_e2e_service_not_in_inject_on_has_no_env_var_and_no_route`);
- a malformed request (section 3 (e)): `400`, or `408` when the request line, header block or body is
  not received in time.

`127.0.0.1` is in `NO_PROXY`, so an HTTP client that honours `NO_PROXY` connects to the route directly
rather than through `HTTP_PROXY`.

**Variables removed from the inherited environment** of an agent session's child, matched ASCII
case-insensitively (`is_agent_scrubbed_env_name`, `launch.rs:1013`): `NONO_RECEIPT_PATH`,
`NONO_AGENT_RECORD_PATH`, every name starting with `NONO_SERVICE_`, and the variable named by an
`env://NAME` user-key URI (`denied_env_for`, `agent_session.rs:286`). nono's own values are appended
afterwards. Tests: `agent_record_e2e_spoofed_contract_variables_do_not_reach_the_child`,
`agent_env_scrub_removes_spoofed_contract_variables`, `agent_sentinel_full_run_neither_key_in_log_files_env_or_argv`.

**The user key is refused under any name, by reference and by value (R2-B-CR-03, plans 126.1-27 and
126.1-28).** The scrub above only removes the one variable the user key is read from. Two further
refusals cover the other ways the same secret could reach the child or a route. Both are refusals
(the launch stops before any process exists), not filters, and neither message shows a value or the
variable name.

1. *By reference (plan 126.1-27).* `refuse_user_key_reuse` (`profile/agent.rs:392`; classifier
   `credential_ref_reads_user_key`, `:326`) runs at both launch sites right after
   `validate_agent_profile_location` (`launch_runtime.rs:425`, `command_runtime.rs:212`), before any
   mint. It refuses when any credential reference of the session names the same `env://` variable as
   `agent.user_key`, compared ASCII case-insensitively (Windows environment names are
   case-insensitive; the `env://` scheme is matched case-insensitively, the name is the leading
   `[A-Za-z0-9_]` run so a trailing `=DEST` does not hide it). The references checked are: every
   string value and every object key of the resolved profile (extends bases already merged, so
   `env_credentials` keys, `network.custom_credentials.*.credential_key`, `env_var`, OAuth2
   `client_secret`, `network.credentials`), `--env-credential` (including comma-separated items), the
   reference element of each `--env-credential-map` pair (the destination is a variable name and is not
   checked) and `--audit-sign-key`. A bare reference is a keyring account and `keyring://`, `file://`
   and `op://` read other stores; none of those is a match. A missing profile or a profile that cannot
   be serialised refuses (fail closed). The message names the path
   (`env_credentials.<key>`, `--env-credential`, `--audit-sign-key`, ...) and never the reference text:
   `agent profile: <path> names the same source as agent.user_key; the user key may only be read by the
   agent-key exchange (the value is not shown)`. Tests: `agent_user_key_reuse_classifier`,
   `agent_user_key_reuse_profile_walk`, `agent_user_key_reuse_cli_flags`,
   `agent_user_key_reuse_controls`, `agent_user_key_reuse_both_sites`,
   `agent_user_key_reuse_loader_discovery` (the reviewed list of production secret-loader call sites).
2. *By value (plan 126.1-28).* The digest taken at mint (section 1 step 3) is compared with every
   environment pair. `check_agent_env_pair` (`launch.rs:965`) guards the three push sites of
   `build_child_env_from` (inherited, `NONO_CAP_FILE`, `config.env_vars`): it refuses on a digest match
   under any name, inherited or appended, and refuses an appended variable named like the user-key
   source (`denied_env`); an inherited denied name is still silently scrubbed. `check_agent_env_final`
   (`launch.rs:995`) re-sweeps the COMPLETE vector at the tail of `build_child_env_from` and the broker
   environment pairs just before the broker block is rebuilt, so a push anywhere else
   (`append_windows_runtime_env`, cwd finalisation) is still covered. `build_child_env` and
   `build_child_env_from` return `Result` for this reason; the refusal happens in
   `spawn_windows_child` before `CreateProcess`. Message: `agent session: a child environment variable
   carries the user key or names its source; refusing to start (the value is not shown)`. The proxy
   half: `SessionSetup::refuse_user_key_credentials` (`session_route.rs:183`, called at
   `server.rs:789`) compares the digest with every STATIC route credential
   (`CredentialStore::any_loaded_credential_has_digest`, `credential.rs:638`, never the session-key
   map) and refuses to start the session proxy: `a route credential carries the agent session's user
   key; refusing to start the session proxy (the value is not shown)`. Tests:
   `agent_user_key_value_appended_refused`, `agent_user_key_value_inherited_refused`,
   `agent_user_key_value_denied_name_appended_refused`,
   `agent_user_key_value_inherited_denied_name_still_scrubbed`, `agent_user_key_value_controls`,
   `agent_user_key_value_final_sweep_refuses_any_pushed_pair`, `agent_user_key_value_push_discovery`,
   `agent_user_key_value_loaded_secrets_zeroized_on_refusal`, and in the proxy
   `session_user_key_value_route_credential_refused`, `session_user_key_value_unrelated_credential_ok`,
   `session_user_key_value_no_routes_ok`.
3. *Source of the user key.* `agent.user_key` accepts `env://` only. `keyring://` is excluded by
   measurement (section 6.4; `agent_user_key_keyring_live` measured `credread=ok` for a `WriteRestricted`
   child).

**Residuals of the value check.** It is a whole-value compare. A child variable that embeds the key in
a larger string (for example `Bearer <key>`) is not caught, and neither is an OAuth2 client secret,
SPIFFE or AWS credential equal to the user key at the proxy (those paths are covered only by the
reference walk in item 1). Order: `prepare_sandbox` loads `env_credentials` before
`refuse_user_key_reuse` runs, so the secret value is read into memory first; the loaded values are
`Zeroizing` and owned by the prepared sandbox, which is dropped (zeroized) when the refusal
propagates (`agent_user_key_value_loaded_secrets_zeroized_on_refusal`). The proxy's comparison with route
credentials is constant time (`token::constant_time_eq`, `credential.rs:638`; plan 126.1-40). The
supervisor's comparison of a child-environment value (`UserKeyDigest::matches`, `agent_session.rs:317`)
is a plain `[u8; 32]` equality and is NOT constant time. Residual, accepted: the compared values are
supplied by the launch configuration and the inherited environment, no child process exists while the
comparison runs, and a match is a refusal that ends the launch. The `nono-agentd` daemon launch
path builds its own environment and has no user key.

---

## 3. Facts from code

Answers to the four questions Liam's wrapper depends on. Commands run on 2026-10-22 on the Windows dev
host: `cargo test -p nono-sandbox-proxy --lib no_proxy` (exit 0, 18 passed) and
`cargo test -p nono-sandbox-cli --bin nono agent_record_e2e_child_env_keeps -- --nocapture` (exit 0,
1 passed), which printed:

```
agent child env proxy/contract names: ["HTTPS_PROXY", "HTTP_PROXY", "NODE_USE_ENV_PROXY", "NONO_AGENT_RECORD_PATH", "NONO_NO_PROXY", "NONO_PROXY_TOKEN", "NONO_RECEIPT_PATH", "NONO_SERVICE_HOMETOWN_URL", "NO_PROXY", "http_proxy", "https_proxy", "no_proxy"]
agent child env NO_PROXY="localhost,127.0.0.1"
```

**(a) `HTTPS_PROXY` / `HTTP_PROXY` ARE set in agent sessions.** Value
`http://nono:<session token>@127.0.0.1:<proxy port>` (`server.rs:250`). The lowercase `http_proxy` /
`https_proxy` and `NODE_USE_ENV_PROXY=1` are also set (`server.rs:287-297`). The agent session path
reuses the ordinary proxy start, which copies `handle.env_vars()` into the child env
(`proxy_runtime.rs`) and then appends the `NONO_SERVICE_*` variables. Tests:
`agent_record_e2e_child_env_keeps_proxy_vars_and_loopback_no_proxy` (perturbation-checked: removing
the loopback seed in `server.rs` made it fail), `test_proxy_env_vars` (`server.rs`).

**(b) `NO_PROXY` is NOT empty.** It is seeded with `localhost,127.0.0.1` (`server.rs:261-262`), then
any bypass hosts are appended (`server.rs:269-274`). The seed is cleared only when
`managed_loopback_upstream` is true (`server.rs:265-268`), and `start` always sets it false in this
fork; session routes target `https://<fqdn>` upstreams, never loopback. An injected FQDN is never a
`NO_PROXY` entry (asserted by the test above). Tests:
`test_no_proxy_empty_when_no_non_credential_hosts` (asserts exactly `localhost,127.0.0.1`),
`no_proxy_pipeline_preserves_localhost_and_loopback_bypass`, `test_no_proxy_excludes_credential_upstreams`.

**(c) Reachability of an injected service (D-02).** The injected FQDNs are reachable only through their
injecting route, in every way this proxy can see. Three rules, all in `nono-proxy`:

1. **CONNECT and forward HTTP.** The host-only predicate `RouteStore::session_host_match`
   (`crates/nono-proxy/src/route.rs:398`) is three-state. `Injected` (the host normalises to an
   injected FQDN in any port, case, trailing-dot or IDNA spelling, or an un-normalisable host whose
   delimiter-separated pieces include one) is denied with audit category `SessionInjectedHostBypass`.
   `Unparseable` (a malformed host that names no injected service, for example `a%00b`) is also
   denied, audited as `HostDenied` with the reason "malformed host in an agent session: cannot be
   proven not to be an injected service" (`session_gate_denial`, `server.rs:1049`). `NotInjected` hosts
   follow the profile allowlist as before. An IP literal never matches. Applied to the CONNECT gate
   and to absolute-form forward HTTP. Tests: `session_route_connect_refusal_spelling_table`,
   `session_route_connect_refusal_idn_spelling`, `session_route_connect_refusal_forward_http_table`,
   `session_route_connect_refusal_non_injected_host_still_tunnels`,
   `session_reach_three_state_predicate`, `session_reach_unparseable_audited_as_host_denied`,
   `agent_connect_e2e_injected_fqdn_refused_in_every_spelling`,
   `agent_connect_e2e_non_injected_hosts_are_not_refused_by_the_session_gate`.
2. **Profile routes.** A route from the profile (or any non-session route) whose upstream targets an
   injected FQDN, in any spelling, or a `*.zone` wildcard covering one, is refused when the session
   routes are merged (`merge_session_routes`, `route.rs:353`); an upstream that cannot be parsed or
   normalised is refused too (fail closed). Tests: `session_reach_profile_route_to_injected_host_refused`,
   `session_reach_unparseable_route_upstream_refused`, `session_reach_unrelated_route_kept`.
3. **Allowlist (plan 126.1-26).** The session proxy refuses an empty allowlist, any allow-all entry
   and any malformed entry before it binds a port (`validate_session_allowlist`,
   `session_route.rs:236`, called first in `start_with_session_routes`, `:291`), and then forces a
   strict host filter. "Allow-all" is decided by ONE classifier,
   `nono::net_filter::allow_entry_is_allow_all` (`crates/nono/src/net_filter.rs:418`): true exactly when
   the entry parses to `HostPattern::Any` (a bare `*`); an entry that does not parse is an error, never
   "not allow-all". The CLI mirror (`validate_inject_allowlist`, `profile/agent.rs:616`, Windows only)
   calls the same classifier and refuses earlier (section 5). An agent session therefore cannot run as
   allow-all by any spelling the host-filter parser accepts. Tests: `allow_all_classify_table`,
   `session_reach_allow_all_refused`, `session_reach_start_refuses_allow_all_before_binding`,
   `session_reach_started_proxy_denies_unlisted` (a CONNECT to an unlisted host gets 403),
   `agent_allow_all_mirrors_agree` (one 9-row table drives both mirrors),
   `session_reach_session_proxy_forces_strict`. Non-agent behaviour of a bare `*` is unchanged
   (`HostFilter::try_new` still accepts it). Wildcard entries over a service zone and IP literals are
   still accepted; that is residual (d) in section 6.1.

A `gateway` FQDN that is in `agent.services` but not in `inject_on` is not refused by these rules: it
is only the exchange endpoint, contacted by the supervisor's own client.

**(d) No `NONO_SERVICE_*` variable exists for a service outside `inject_on`, and inherited
`NONO_SERVICE_*` variables are scrubbed.** `session_service_env_vars` emits exactly one pair per
`inject_on` service (`session_route.rs:90`); `ProxyHandle::env_vars` emits none and no `*_BASE_URL`
for session routes (`session_route_handle_env_has_only_d04_vars_no_base_url`). Inherited names with
the `NONO_SERVICE_` prefix are dropped case-insensitively (`launch.rs:1013`). Tests:
`agent_record_e2e_service_not_in_inject_on_has_no_env_var_and_no_route`,
`agent_record_e2e_spoofed_contract_variables_do_not_reach_the_child`,
`agent_env_scrub_removes_spoofed_contract_variables` and `..._case_insensitively_by_prefix_class`.

**(e) Request framing and deadlines (plans 126.1-15 and 126.1-16).** The proxy parses the client's
header block once, before method dispatch, with a strict RFC 9112 parser
(`parse_request_headers`, `crates/nono-proxy/src/http_headers.rs:307`). Refused with
`400 Bad Request` (empty body, `Connection: close`; `refuse_malformed`, `server.rs:1921`): non-UTF-8 or NUL bytes,
obs-fold, a line without a colon, an empty or non-token name, whitespace before the colon, any control
byte including a bare CR, a duplicate `Host`, `Content-Length`, `Authorization` or
`Proxy-Authorization` (identical values included), a non-digit or overflowing `Content-Length`, any
`Transfer-Encoding`, and data after the terminating empty line. Forward HTTP additionally requires the
`Host` header to equal the absolute-URI authority, else `400` and nothing is connected
(`forward_host_matches_authority`, `server.rs:1262`). The upstream request then carries the proxy's own
`Host: <authority>`, never the client's (plan 126.1-39, below). The reason goes to the
audit trail (`MalformedRequest`) and the log; it never contains a header value. Tests:
`header_strict_*` (17), `header_strict_matrix_every_entry_path`.

Deadlines: the request line and header block must arrive within the header-read timeout, and every
request body read has a deadline (`REQUEST_READ_TIMEOUT`, 30 s, `reverse.rs:51`; on a session route the
body deadline is capped at the key's remaining TTL). On expiry the proxy sends `408 Request Timeout`
with `Connection: close` (`REQUEST_TIMEOUT_RESPONSE`, `server.rs:1751`). Tests:
`header_read_deadline_idle_connection`, `session_route_expiry_read_deadline_caps_ttl`,
`body_read_helper_used_everywhere`, `proxy_state_dropped_after_idle_connection_deadline`.
**Bounded head and strict request line (plan 126.1-31; R2-A-WR-02, R2-A-IN-01, R2-A-IN-02).** This
replaces the earlier residual that the request line was read with an unbounded `read_line`.
`read_request_head` (`server.rs:1827`) now reads BYTES, and every line goes through a `take` cap: the
request line at `MAX_REQUEST_LINE` = 8 KiB including the terminator (`server.rs:1757`), each header
line at the remaining header budget (`MAX_HEADER_SIZE` = 64 KiB, `server.rs:47`) plus room for the
terminator and one detection byte, so a header block of exactly 64 KiB is accepted and one more byte is
refused. A line with no LF stops at its cap. Responses (each with `Content-Length: 0` and
`Connection: close`, each audited as `MalformedRequest`):

| Condition | Status |
|---|---|
| request line reaches 8 KiB without finishing (`RequestHead::LineTooLong`) | `414 URI Too Long` |
| header block over 64 KiB, or one LF-less header line (`RequestHead::TooLarge`) | `431 Request Header Fields Too Large` |
| non-UTF-8 byte in the request line or a header | `400` |
| request line failing the strict parser | `400` |

After a 414, 431, 400 or 408 (plan 126.1-37 added the last two: `refuse_malformed` and the 408 arm go
through `reject_and_drain`) the proxy writes the response, half-closes and drains at most 256 KiB for at most 1 s
in a fixed 4 KiB buffer (`reject_and_drain`, `server.rs:1902`), so the close is not a TCP reset that
destroys the response in flight. The strict request line, `parse_request_line_strict`
(`http_headers.rs:269`), is the single gate for CONNECT, forward and reverse requests (the reverse
parser delegates to it; `handle_connection`, `server.rs:1948`, runs it before the header gate). It
requires exactly one CRLF or LF terminator, UTF-8, exactly three tokens split on single SP, a non-empty
method made only of token characters, a non-empty target with no byte at or below 0x20 and no DEL, and
a version of exactly `HTTP/1.0` or `HTTP/1.1`. A double SP, an extra token, a control byte or NUL in the
method or target, `HTTP/0.9` style, `HTTP/2.0` and a missing terminator are all `400`. Absolute-form
targets and non-ASCII UTF-8 targets still pass. The error types carry no token text. Tests:
`request_line_strict_table`, `request_line_strict_error_has_no_token_text`,
`header_line_bound_lf_less_header`, `header_line_bound_lf_less_request_line`,
`header_line_bound_exact_budget`, `request_line_strict_non_utf8_header_audited`, and six framing rows
(LF-less 128 KiB header line, LF-less 16 KiB request line, 0xFF in a header value, 0xFF in the target,
NUL in the method, `HTTP/2.0`) in `header_strict_matrix_every_entry_path`, each run against all four
entry paths (reverse session, reverse no-credential, forward, CONNECT) with the same status, an audit
event, and zero upstream accepts and bytes. A head that ends before the blank line is refused
(`RequestHead::Truncated`, plan 126.1-39, below). The time to receive the head is bounded by the
header-read deadline above. The audit mode of a head rejection comes from the raw first line
(`head_mode`, `server.rs:1804`: a line starting `CONNECT ` is `Connect`, anything else `Reverse`), so
an oversize or malformed CONNECT head is audited as `Connect`; before plan 126.1-37 it was audited as
`Reverse` (tests `head_reject_mode_connect`, `head_reject_400_and_408_drained`).

**Session-route client headers are allowlisted (plan 126.1-32; R2-A-WR-04).** On an agent session
route (`RouteStore::is_session_route`) the proxy forwards ONLY these client headers, matched
case-insensitively (`SESSION_ROUTE_FORWARD_ALLOWLIST`, `reverse.rs:1726`; `filter_headers`,
`reverse.rs:1682`): `accept`, `accept-encoding`, `accept-language`, `content-type`, `content-encoding`,
`user-agent`, `x-request-id`, `idempotency-key`. The proxy itself writes `Host`, `Content-Length` and
the injected `Authorization`. Everything else is DROPPED, not refused: for example `Cookie`,
`X-Api-Key`, `Forwarded`, `X-Forwarded-*`, `X-Original-URL`, `X-HTTP-Method-Override`, a client
`Authorization`, `Origin`, `Referer`, `Range`, `If-*`, `Cache-Control`, the Connection family and any
custom `X-*`. The strip list and hop-by-hop names still apply on top. Dropped names (never values) are
joined into one `debug!` line. Non-session routes keep the previous strip list, and the two SPIFFE
handlers are never session routes. A client that relied on `Range` or `If-None-Match` through a
session route loses them; adding a name is a reviewed code change. Tests:
`session_header_allowlist_contents_are_exact`, `session_header_allowlist_filter_drops_others`,
`session_header_allowlist_non_session_unchanged`,
`session_header_allowlist_every_allowed_name_passes_mixed_case`, and end to end
`session_header_allowlist_drops_others`, `session_header_allowlist_every_allowed_name_passes`,
`session_header_allowlist_no_values_logged`.

**The injected request is assembled in one exact-size zeroizing buffer (plan 126.1-32; R2-A-WR-03).**
`assemble_upstream_request` (`reverse.rs:1869`) builds the whole upstream request head push-only in ONE
`Zeroizing` buffer allocated at its exact final length (`upstream_request_len`, `reverse.rs:1798`, with
checked arithmetic: an overflow is a `ProxyError::HttpParse` refusal) on the reverse path and both
SPIFFE handlers, so request assembly leaves no crate-owned copy of the agent key in freed, unzeroed
heap. The credential-bearing target (`url_path` and `query_param` modes), the upstream URL and the
wire path are exact-capacity `Zeroizing` strings; percent-encoding is done in place (byte-for-byte
equal to `urlencoding` for every printable ASCII byte); the `credential.rs` header values (`Bearer`,
basic-auth, formatted) are built in place by `copy_secret_exact` (`credential.rs:47`),
`build_bearer_value` (`:58`), `build_header_value` (`:75`) and `build_basic_auth_value` (`:95`), each
reserving its final length first. Tests: `session_key_zeroize_capacity_stable` (and the
`url_path_and_query_param` and `spiffe_builder` variants), `session_key_zeroize_bytes_identical`,
`session_key_zeroize_length_overflow_is_a_refusal`,
`session_key_zeroize_percent_encoding_matches_urlencoding`, `session_key_zeroize_bearer_in_place`.

**Exactly which copies of a credential exist (plan 126.1-40; R3-A-WR-04, R3-A-WR-05).** Earlier text
said that no `format!`, `replace` or `to_owned` is applied to a credential. That was too strong: the
`url_path` probe in `validate_substituted_url_path` used `str::replace`, the forward-path gate copied a
decoded path through plain `String`s, and the structural scan, keyed to field names, saw neither.
What is true now:

- *Fixed.* The `url_path` probe and its baseline are built with `build_header_value`
  (`validate_substituted_url_path`, `credential.rs:818`), with no `str::replace`. The forward-path gate
  (`forward_path_matches_policy`, `config.rs:1825`) normalises through `normalize_path_zeroizing`
  (`config.rs:1648`) over borrowed segments (`resolve_dot_segments_borrowed`, `:1623`): decoded bytes are a
  `Zeroizing<Vec<u8>>` when urlencoding allocated, invalid UTF-8 goes through an exact-size zeroizing
  lossy decode (std `from_utf8_lossy` can grow and leave a copy), and the result is a
  `Zeroizing<String>` reserved at exact size. It returns `None` on allocation failure or size overflow,
  and the gate treats `None` as a mismatch (fail closed). The comparison stays on the post-splice path
  (the review's option of checking the pre-splice path was not taken; the check is defence in depth).
  The buffered OAuth capture response (`read_capped_response`, `reverse.rs:2850`) grows into a NEW
  `Zeroizing` buffer (`append_zeroizing`, `:2901`) through a `Zeroizing` 8 KiB read buffer, because growing
  a `Zeroizing<Vec<u8>>` in place freed unzeroed allocations of a response that carries tokens.
- *Copies that remain* (accepted):
  1. `KeyMaterial::duplicate_for_route` (`agent_key.rs:109`): `str::to_owned` into a `Zeroizing<String>`,
     exact size, one per injecting route. A copy of the agent key, held in zeroizing memory.
  2. `parse_mint` (`agent_key.rs:262`): serde_json deserialises the key straight into a
     `Zeroizing<String>`; when the JSON string contains escapes serde_json uses an internal scratch
     buffer this crate cannot zeroize. The mint response body is copied into an exact-size `Zeroizing`
     buffer (`send`, `agent_key.rs:424`), but hyper's original `Bytes` is not zeroized.
  3. T-126.1-144: copies made outside this crate: the `url::Url` value parsed from the
     credential-bearing upstream URL (`url_path` and `query_param` modes only; the header modes never
     put the credential in a URL), hyper's `HeaderValue` and I/O buffers, and tokio-rustls record
     buffers.
  4. The proxy session token handed to the sandboxed child (the `HTTP_PROXY` URL, the environment
     values and the `proxy_url` clones in `ProxyHandle::env_vars`) is built into plain `String`s. It
     is the child's own credential, not an upstream credential, and the child knows it by design.
  5. A scanner cannot prove the absence of copies (see the guards below).
  6. `urlencoding::decode_binary` in the `Owned` case returns its own `Vec`: one exact-capacity buffer,
     wrapped in `Zeroizing` at once, with no copy beyond it.
  7. The tokio `BufReader` internal buffer (plan 126.1-39, T-126.1-173; below).
- *The primary guards are behavioural capacity tests; the structural scanner is secondary.* The
  capacity tests are `credential_load_zeroize_header_capacity_exact` (secret lengths 1, 31, 32, 100 and
  1000, with the default format and a multi-piece format), `credential_load_zeroize_basic_auth_capacity_exact`,
  `credential_load_zeroize_url_path_probe_in_place` (an 18-row differential against the old `replace`
  logic, at least 6 refusals), `normalize_path_zeroizing_matches_normalize_path` (43 paths, plus exact
  capacity), `forward_path_gate_uses_zeroizing_normalizer` and `session_key_zeroize_capacity_*`
  (`reverse.rs`). They cover the builders and `CredentialStore::load`, not every path. The multi-piece
  format matters: with a two-piece format `str::replace` lands on exact capacity by luck, so a revert of
  `load` would go unnoticed. The scanner `session_key_zeroize_no_format_with_secret` is
  secondary. It scans the production regions (test items are skipped; it asserts that no `#[test]` is
  inside a region and panics on an empty one) of `reverse.rs`, `credential.rs`, `session_route.rs`,
  `config.rs`, `agent_key.rs` and `server.rs` for copy forms applied to terms derived from a credential:
  `format!`/`format_args!`; `.to_string`/`.to_owned`/`.clone`/`.to_vec`/`.into`/`.into_owned`/`.concat`;
  `.replace`/`.replacen`/`.join`; `String::from`/`Vec::from`/`Box::from`/`urlencoding::encode`;
  `push_str`/`extend_from_slice`/`extend`/`insert_str`. Its terms are a fixed name list, bindings
  initialised from a strong term, bindings declared as `Zeroizing`/`KeyMaterial`, and every parameter
  and binding of a function that returns one of those; `request` deliberately does not propagate. So the
  taint follows names, not data flow. Each allowlist entry carries an exact count and a reason (the
  exact-size builders; a few documented false matches such as error-text formats; the session-token
  residual of item 4), so one more copy in an allowlisted function fails. A 17-probe self-test asserts
  exactly one finding per probe.

**Forward HTTP closes and is time-bounded (plan 126.1-33; R2-A-WR-05).** `forward_headers`
(`server.rs:1225`) drops every name in the shared `HOP_BY_HOP_HEADER_NAMES` list (`reverse.rs:1637`:
Connection, Keep-Alive, Proxy-Connection, TE, Trailer, Upgrade) and every header the
client named in its `Connection` header, then appends exactly one `Connection: close`. Each upstream
read in the relay is bounded by an idle timeout `FORWARD_UPSTREAM_IDLE_TIMEOUT` = 30 s
(`server.rs:704`) and the whole relay, including writes to the client, by `FORWARD_RESPONSE_DEADLINE`
= 300 s (`server.rs:708`). On expiry the relay stops, the audit event is recorded with the status seen
so far and both sockets are dropped (the client sees a truncated response). Consequences: keep-alive to
the origin is gone, and **Upgrade/WebSocket over the forward path no longer works**. Tests:
`forward_close_hop_by_hop_stripped`, `forward_close_keepalive_origin_finishes`,
`forward_close_trickle_origin_deadline`, `forward_close_shares_hop_by_hop_list` (iterates the shared
constant so the lists cannot drift). The idle timeout is the same 30 s before the first byte as after
it; the connect timeout is unchanged.

**Forward HTTP: Host is pinned, the write is bounded, a hangup is audited (plans 126.1-37 and
126.1-39; R3-A-WR-01, R3-A-WR-02, R3-A-IN-07).** `forward_headers` (`server.rs:1225`) writes
`Host: <authority>` first and unconditionally (built with `extend_from_slice`, no `format!`) and always
drops the client's own `host` field, so `Connection: host`, an absent `Host` or any casing cannot
remove or replace it: the upstream request carries exactly one proxy-written `Host`, the absolute-URI
authority. Tests: `forward_close_connection_host_nominated`, `forward_close_host_absent_and_case`. The
upstream request is written in 64 KiB chunks (`write_upstream_request`, `server.rs:1739`,
`UPSTREAM_WRITE_CHUNK`) under the same `FORWARD_RESPONSE_DEADLINE`, and that deadline starts BEFORE the
write: an upstream that never reads is cut at 300 s, the relay is skipped, an audit event with status
502 is recorded and both sockets are dropped (the client sees the connection close with no
response). The chunking is needed on Windows: a single 15 MiB `write_all` is absorbed whole by the
socket buffers, while a chunked write blocks after about 128 KiB. A client that hangs up mid-response
now ends the relay loop instead of returning an error, so the one audit event (status seen so far)
is still recorded. Tests: `forward_close_upstream_never_reads_deadline`,
`forward_close_client_write_error_audited`.

**Proxy lifetime: shutdown ends every connection (plan 126.1-37; includes a planner-found item).**
`accept_loop` (`server.rs:973`) gives each spawned connection task a clone of the shutdown receiver and
races `handle_connection` against `wait_for_shutdown` (`:1034`). The losing future is dropped: its
sockets close and its `Arc<ProxyState>`, which holds the session agent key, is released;
`active_connections` is decremented on both arms. `wait_for_shutdown` returns when the value is `true`
OR the sender is gone, and the accept loop's own arm uses it: a dropped `ProxyHandle` is a shutdown,
and the accept loop no longer busy-spins on a closed channel (measured before the fix: 1,300,736 loop
iterations in 1 s). `impl Drop for ProxyHandle` (`:112`) also sends `true`; that send is belt and
braces and is not independently testable, because dropping the handle drops the sender and the
closed-channel handling already shuts down. `connect.rs` and `external.rs` are unchanged: dropping
their futures closes their sockets. The CLI owners keep the handle for the whole run
(`execution_runtime`, `proxy_command`, `exec_strategy_windows/agent_session.rs`); the `nono-agentd`
daemon deliberately `std::mem::forget`s it (daemon lifetime; those tenants are not agent-key
sessions). Residual: cancellation latency is bounded by the next poll of the cancelled future; a task
blocked in a non-async call would not be preempted (none is known on these paths). Tests:
`proxy_lifetime_closed_channel_no_spin`, `proxy_lifetime_handle_drop_is_shutdown`,
`proxy_lifetime_shutdown_ends_connect_tunnel`, `proxy_lifetime_shutdown_ends_stalled_forward`, and
`proxy_state_dropped_after_idle_connection_deadline` (rewritten: it now asserts that shutdown releases
the state within 2 s while the header deadline is 30 s; its old premise, that an idle connection pins
the state until the deadline, was the bug).

**Reverse exchanges close and are time-bounded (plan 126.1-38; R3-A-WR-03).** Every reverse upstream
request (plain credential routes, session routes, capture routes and both SPIFFE handlers) always
carries `Connection: close` (`CONNECTION_CLOSE_LINE`, `reverse.rs:1794`, counted in
`upstream_request_len`; the old `connection_close` field is gone). A client's own `Connection` header
was already stripped by the shared hop-by-hop list, so exactly one such line reaches the upstream.
The bounds are a `Copy` struct `ReverseBounds` (`reverse.rs:69`) carried on `ReverseProxyCtx`; the
production value `ReverseBounds::PRODUCTION` is set in one line in `server.rs` (`:2290`):

| What | Bound | Source |
|---|---|---|
| Upstream TLS handshake | the connect timeout, 30 s; expiry is a 502 with the fixed text "TLS handshake timed out" | `UPSTREAM_CONNECT_TIMEOUT` `reverse.rs:43`, `connect_upstream_tls` `:2369` |
| Upstream request write (head, then body in 64 KiB chunks) | the exchange deadline; expiry is a 502 and an `UpstreamConnectFailed` audit event with the fixed reason "upstream request write timed out" | `send_upstream_request` `:128` |
| Each upstream read | idle timeout 300 s | `REVERSE_UPSTREAM_IDLE_TIMEOUT` `:58` |
| The whole exchange, and each client write | one absolute deadline, 3600 s, and on a session route no later than the agent key's remaining TTL | `REVERSE_RESPONSE_DEADLINE` `:64`, `ReverseBounds::start_exchange` `:90`, `relay_response_streaming` `:2512` |
| Capture route (buffered response) | min(30 s `CAPTURE_READ_TIMEOUT`, idle) per read, and the overall deadline; denial is 502 `CaptureBufferOrRewriteFailed` | `read_capped_response` `:2850` |

`start_exchange` computes the deadline with `checked_add` (an overflow refuses the exchange) and takes
the key's remaining TTL from `credential_store.seconds_until`, the same source the body-read deadline
uses. On expiry or a client write error the loop breaks, the status seen so far is audited and the
connection ends (before this plan a client write error on the reverse path propagated without an audit
event). **Consumer-visible:** a reverse or session-route client sees the connection end when the
upstream sends nothing for 300 s, when an exchange exceeds 3600 s, or, on a session route, when the
key's TTL runs out mid-exchange. Long SSE or LLM streams below those bounds are unaffected; the sizing
of the two bounds is an accepted risk (T-126.1-168) and was not measured against the real services.
**Residuals:** (a) the TTL cap has whole-second granularity (`seconds_until`), so it can exceed the
true remaining TTL by under 1 s; (b) the `send_error` calls on capture-deny paths are small client
writes with no bound of their own (only the buffered body release is under the deadline); (c) no
end-to-end test drives a started `ProxyHandle` with a shortened reverse bound (the session FQDN
cannot be loopback), so the production wiring is covered by reading, not by a test. Tests:
`reverse_close_every_route_sends_connection_close`, `reverse_close_tls_handshake_bounded`,
`reverse_close_upstream_write_bounded`, `reverse_close_trickle_deadline`,
`reverse_close_idle_bound_ends_stalled_response`, `reverse_close_capture_bounded`,
`reverse_close_capture_trickle_deadline`, `reverse_close_exchange_window_is_capped_and_checked`,
`session_route_keepalive_upstream_closes_at_idle`, `session_route_deadline_capped_at_key_ttl`,
`session_route_keepalive_state_dropped_after_shutdown`.

**Head handling: a truncated head is refused, nominated headers are dropped by one function, head
buffers zeroize (plan 126.1-39; R3-A-IN-01, R3-A-IN-02, R3-A-IN-03).** `read_request_head`
(`server.rs:1827`) returns `RequestHead::Truncated(mode)` (`:1780`) when the connection reaches EOF
before the blank line that ends the header block, and when the request line has no terminator;
`handle_connection` audits `MalformedRequest`, answers `400` with `Connection: close` through
`reject_and_drain` (harmless after EOF) and forwards nothing. This replaces the earlier residual that
such a head was treated as complete. Tests: `head_truncated_kinds`, `head_truncated_refused` (live
proxy, half-close, exactly one `MalformedRequest`, zero upstream accepts and bytes),
`head_complete_still_ok`. Headers named in the client's `Connection` header
(`http_headers::connection_nominated_names`, `http_headers.rs:129`: comma lists, optional whitespace,
case, empty items, several `Connection` lines) are dropped by ONE function used by the forward path
and by the reverse `filter_headers` (`reverse.rs:1682`) on every route; a session route keeps its
allowlist on top. Nominations only ever drop client headers: the proxy-written `Host`,
`Content-Length`, injected credential header and `Connection` are added afterwards, so a client cannot
nominate them away. Reverse routes that are not session routes therefore no longer forward headers
named in the client's `Connection` header. Tests: `connection_nominated_names_unit`,
`header_pin_nomination_never_removes_proxy_owned`, `header_pin_reverse_drops_nominated`. The
request-line buffer, the header-block buffer and the read-ahead copy are `Zeroizing<Vec<u8>>`
allocated at their caps (`REQUEST_LINE_BUF_CAP` = `MAX_REQUEST_LINE + 1`, `:1794`;
`HEADER_BLOCK_BUF_CAP` = `MAX_HEADER_SIZE + 3`, `:1798`; `read_ahead_copy`, `:1889`), so they never
reallocate; header lines are read straight into the one header-block buffer (no per-line buffer), and
both raw buffers are dropped (zeroed) right after their strict parse. Test
`head_buffers_presized_no_realloc` pins the types and the capacity; zeroing on drop is not observable
from safe code. **Residual (accepted, T-126.1-173):** the tokio `BufReader`'s internal buffer can hold
`Proxy-Authorization` bytes and is not zeroized, because tokio exposes no mutable access to it. The
session token is known to the child, so this is the same class as T-126.1-144 (module doc of
`server.rs`, and `read_ahead_copy`).

**CI guard (plan 126.1-33; R2-A-WR-06; one script since plan 126.1-43, R3-A-IN-06).** The guard body
lives in `scripts/check-release-graph.sh` (LF endings, mode 100755). The step "Assert release graph
excludes proxy test-support" in `.github/workflows/ci.yml` runs `bash scripts/check-release-graph.sh`,
and `release.yml` has a job `release-graph-guard` (ubuntu-latest, checkout of `RELEASE_TAG`) that the
`build` job `needs`, so a tag or dispatch release cannot build without it (`release`,
`publish-crates` and `update-homebrew-core` follow `build`). The script runs `cargo tree -p
nono-sandbox-cli -e normal,build,features -i nono-sandbox-proxy` four times, with `--target all` and
with `--target x86_64-pc-windows-msvc`, each for the default feature set and for every non-test
feature of `nono-sandbox-cli` (enumerated from `cargo metadata` with `jq`; the test-only features
`test-trust-overrides` and `layer-fault-injection` are skipped, and today the enumeration yields
`system-keyring`). Each run fails if the proxy is absent from the graph (blindness), if the
enumeration is empty, or if `test-support` appears. A new test-only feature must be added to the skip
list in the script and the `Cargo.toml` comment. Validated locally only (plan 126.1-43: exit 0 on
the tree, exit 1 with a deliberate `test-support` edge in `crates/nono-cli/Cargo.toml`, a hard
failure for a misspelt package name); it has not run on the CI runners.

**Network egress outside the proxy.** With an active proxy, nono sets the capability network mode to
`ProxyOnly { port }` (`proxy_runtime.rs`). On Windows that mode is enforced by the existing WFP
backend selection (`crates/nono-cli/src/exec_strategy_windows/network.rs:1642-1645`). That enforcement
is not part of this phase and no phase 126.1 test exercises it.

---

## 4. Receipt and records

**Enforcement receipt.** `schema_version = 2` (`RECEIPT_SCHEMA_VERSION`, `crates/nono/src/receipt.rs:252`)
with 14 census rows; `LayerId::AgentKeyInjection` is the 14th (`receipt.rs:131`). The row is
`Confirmed` for a launched agent session only when the proxy has a bound port and every `inject_on`
route was actually installed (`agent_key_confirmed_from`, `launch.rs`; tests
`agent_census_confirmed_needs_enforcing_facts`, `agent_key_injection_e2e_confirmed_schema2_with_14_rows`).
It is `Unconfirmed` for a refused mint, for a session refused after the mint, and for any pre-gate
refusal of an agent session (`census_for_pre_gate_refusal`, `launch.rs:3047`,
`agent_census_pre_gate_rows_never_not_applicable`): an agent refusal receipt never reports the session
as non-agent. It is `NotApplicable` only for a non-agent session
(`agent_key_injection_e2e_non_agent_session_is_not_applicable`).

**`pid = 0` (D-07; sharpened by plan 126.1-30).** `pid = 0` means no process was ever created. It
occurs only on a `Refused` receipt (`receipt.rs:289-293`; producers `build_unspawned_refusal_receipt`,
`launch.rs:3214`, and `build_unspawned_refusal_receipt_after_mint`). Every refusal AFTER `CreateProcess`
carries the child's real non-zero `pid` and its `token_arm` (section 1, `refuse_spawned_child`), and
there is exactly one `Refused` record per session. The invariant is enforced by
a test-only check (`receipt_pid_invariant_holds`, `launch.rs`, `cfg(test)`), not by a runtime guard.
Liam's `validate_startup` checks `pid` before `outcome`, so a refused receipt surfaces there as a `pid`
error. This is harmless because Liam is never launched on a refused session.

**`AgentSessionRecord`** (`receipt.rs:536`, `schema_version = 1`, `AGENT_RECORD_SCHEMA_VERSION`,
`receipt.rs:315`; 11 fields, `deny_unknown_fields`): `schema_version`, `session_id`, `agent_id`,
`purpose`, `key_id` (lowercase UUID string), `key_expires_at_unix`, `injected_on`, `direct_gateway`
(true only when `inject_on` contains `gateway`), `profile_version`, `proxy_port`,
`written_at_unix` (supervisor clock). Validated against Liam's vendored
`contracts/agent-record.schema.json` (`crates/nono-cli/tests/agent_record_schema.rs`;
`agent_record_e2e_values_equal_exchange_response_and_profile`).

**`SessionEndRecord`** (`receipt.rs:564`, `END_RECORD_SCHEMA_VERSION`, `receipt.rs:318`,
`schema_version = 1`): `schema_version`, `session_id`, `key_id`, `key_revoked`, `ended_at_unix`.

**When each file exists** (all under `%PROGRAMDATA%\nono\receipts\<sid>\`):

| Situation | `.receipt.json` | `.agent.json` | `.end.json` | Chained `<sid>.jsonl` record |
|---|---|---|---|---|
| Allowlist or profile validation refused (before step 2) | no | no | no | no |
| Mint refused (step 3) | yes, `Refused`, `pid = 0` | no | no | yes, `Refused` |
| Refused after mint, before the gate (proxy start failure, non-UTF-8 record path, any error before the spawn, unmeasured token arm) | yes, `Refused`, `pid = 0`, `AgentKeyInjection` row `Unconfirmed` (every live row `Unconfirmed`, null handles) | no | yes | yes, `Refused` |
| Refused at or after the gate (a gate layer, projection write/grant/verify failure, job assignment, resource limit, missing record hold, resume failure, attestation `Err`, failed `Ran` write) | yes, rewritten as `Refused` with the real `pid` and `token_arm` | no (deleted if written) | yes | yes, ONE corrective `Refused` (real `pid`) after the `Ran` record, if one was written |
| Launched and ran | yes, `Ran` | yes | yes, after the child exits | yes, `Ran` |
| Supervisor hard-killed while running | yes | yes | no | yes |
| Pre-gate or unspawned `Refused` chain write failed (no `Ran` record exists) | no | no | yes, if that write succeeds | no |
| Post-spawn corrective `Refused` chain write failed after the gate chained `Ran` (plan 126.1-41) | no (the `Ran` projection is removed) | no (deleted) | yes | the earlier `Ran` record stays last and is false (the child never ran); the guard's fallback adds a `Refused` record with the real `pid` only if the sink works at finish |

The "refused after mint, before the gate" receipt is written by the revoke guard when the session
directory has no `.receipt.json` yet and no `Refused` record was already chained for the session
(`refusal_emitter`, `run_revoke_once`; plan 126.1-30; tests
`agent_end_record_guard_emits_refusal_only_without_receipt`,
`agent_end_record_e2e_session_abandoned_before_the_gate_still_revokes` [A9],
`agent_refusal_e2e_proxy_start_failure_records_refused`, `agent_end_record_no_double_receipt_after_gate`).
Pre-gate emitters that run after the live probe (job assignment, resource limit, missing hold, resume
failure) keep their probed census instead. The first "chain write failed" row: the unspawned writers write the
projection only after the chain record succeeded (`write_unspawned_receipt`, `launch.rs`), so on that
path no `.receipt.json` exists, only the degrade log line and, if it can be written, `.end.json`. The
last row (plan 126.1-41, R3-B-WR-01): the gate had already chained `Ran` and written the projections;
when the corrective `Refused` chain write fails, `reconcile_agent_projections` removes `.receipt.json`
and `.agent.json` (a `Ran` projection must not outlive a refusal), and the guard's fallback (section 1)
chains a `Refused` record with the real `pid` once the sink works. While the sink stays down the chain
ends in `Ran` for a session whose child was terminated before it ran, and only the absence of the two
projections and the presence of `.end.json` show it.

**A chain-write failure refuses every agent session (B-CR-02, plan 126.1-20).** For an agent session
the gate treats the receipt as required whatever `RequireReceipts` is set to, and
`emit_enforcement_receipt_bytes` (`launch.rs:2725`) returns bytes only when the chain write succeeded.
The launch is refused with the `EnforcementReceiptEmitter` layer, and no `.receipt.json` or
`.agent.json` is written. Tests: `agent_receipt_fail_chain_write_refuses_agent`,
`agent_receipt_fail_non_agent_posture_unchanged`.

Sources: `prepare_agent_launch` (`agent_session.rs:1338`), `emit_unspawned_refusal_receipt_in`,
`emit_unspawned_refusal_receipt_after_mint`, `emit_pre_gate_refusal_receipt_in` (`launch.rs:3137`),
`reconcile_agent_projections` (`launch.rs:2876`), tests `agent_refusal_e2e_http_500` and the eight
other `agent_refusal_e2e_*` modes, `agent_files_acl_e2e_refused_session_has_receipt_only`.

**Plain projections and the chained sink (D-05).** The hash-chained sink
`%PROGRAMDATA%\nono\receipts\<sid>.jsonl` remains the tamper-evident record (`nono receipt verify`,
`list`, `show`). Each line is `{sequence, prev_head, leaf_hash, chain_head, receipt}`. The three files
in the per-session directory are plain projections and are not chained. `.receipt.json` holds exactly
the bytes that were hashed into the chain record (`emit_enforcement_receipt_bytes`),
so `hash_receipt_event(<.receipt.json bytes>)` equals that record's `leaf_hash`
(`agent_record_receipt_json_hash_equals_chain_leaf_hash`). On a refusal after the
`Ran` record was written, the chain gains a corrective `Refused` record and `.receipt.json` is rewritten
to the `Refused` bytes.

**Content-free.** None of the three record types carries key material, `on_behalf_of` or hostnames
(`crates/nono-cli/tests/receipt_content_free_scan.rs`). The sentinel scan
`agent_sentinel_full_run_neither_key_in_log_files_env_or_argv` finds neither the user key nor the
agent key in tracing output, any file under the sink, the child env block or the command line.

**Session audit events carry no request path on session routes (A-WR-07, plan 126.1-17).** The
structured network audit event store records no path for a request served by an agent session route
(`log_reverse_proxy` is passed `None` for `is_session_route`, `crates/nono-proxy/src/audit.rs:326`;
test `session_route_c4_audit_events_path_free`). This is **not** a global claim: events for other
traffic of the same session still record the request path. Forward HTTP to a non-injected host
(`log_l7_request`, `audit.rs:280`) records the inbound path, with the
phantom-token redaction and the query redacted, and a profile route that is not a session route does
the same. See section 8.

---

## 5. Refusals

Every refusal happens before a child process exists, except the gate refusals, which terminate the
suspended child before it runs. `ConfigParse` errors print as `Configuration parse error: <msg>`,
`ProfileParse` as `Profile parse error: <msg>`, `SandboxInit` as `Sandbox initialization failed: <msg>`,
`LayerAttestationFailed` as `Startup self-attestation failed for layer AgentKeyInjection: <reason>`,
`PolicyLoadFailed` as `Machine policy load failed: <reason>` (`crates/nono/src/error.rs:77`, `:140`,
`:158`, `:275`, `:411`). Agent-profile messages carry the prefix `agent profile: ` (`refuse`,
`profile/agent.rs:493`). No message embeds a run of spaces: they are single-spaced text, so a
substring match on any phrase quoted below works (plan 126.1-22; tests `agent_msg_*`).

| Condition | Message | Source |
|---|---|---|
| Agent profile or `--purpose` on Linux/macOS (D-13) | `agent sessions are Windows-only in this release` | `profile/agent.rs:178` |
| `--purpose` with a profile that has no agent block (A11) | `agent profile: --purpose requires an agent profile (the selected profile has no agent block)` | `resolve_agent_launch`, `profile/agent.rs:452` |
| Agent profile without `--purpose` | `agent profile: an agent profile requires --purpose <PURPOSE> (valid purposes: servicing, origination, collections, analytics, marketing, compliance-review, internal-support)` | `resolve_agent_launch`, `profile/agent.rs:452` |
| Agent profile with `--detached`, the internal supervisor flag, or `NONO_DETACHED_LAUNCH` set (A5), in `nono run` | `agent profile: agent sessions cannot run as a detached supervisor (--detached or NONO_DETACHED_LAUNCH); the session key lifetime is bound to the foreground supervisor` | `agent_detached_refusal`, `profile/agent.rs:486` |
| Foreground `nono run --detached` with `--purpose`, or with a profile that is (or cannot be proven not to be) an agent profile: refused before anything is spawned | the same message | `detach_preflight`, `app_runtime.rs:287` |
| Unknown purpose, wrong case, surrounding whitespace | `agent profile: unknown --purpose (valid purposes: ...)` | `resolve_agent_launch`, `profile/agent.rs:475` |
| Agent profile loaded by any command other than `nono run` (`shell`, `wrap`, `learn`, `proxy`) | ``profile '<name>' declares an agent block; agent sessions are only supported by `nono run` (fail-secure: not started)`` | `check_agent_block`, `profile/mod.rs:3331` |
| Agent block in a profile that is not a local user profile: pack store, registry pack or built-in policy (B-WR-10) | ``profile '<name>' declares an agent block but was resolved from <the pack store / a registry pack / the built-in policy>; agent blocks are honoured only from a local user profile (the user profile directory or an explicit file path), because the agent block chooses where the user key is sent (fail-secure: not started)`` | `check_agent_block`, `ProfileOrigin::may_carry_agent` `profile/mod.rs:3209` |
| `nono agent launch` with an agent profile, client side (D-14) | ``nono agent launch: profile '<name>' declares an agent block; agent sessions are only supported by `nono run` (D-14) (fail-secure: no request was sent)`` | `refuse_agent_profile`, `agent_cli.rs:641` |
| `nono agent launch --profile <name>` where the profile cannot be resolved (a typo, a missing file, an uninstalled registry pack): still refused, but not called an agent profile | ``Sandbox initialization failed: nono agent launch: profile '<name>' could not be resolved (<error>); it cannot be shown to declare no agent block (fail-secure: no request was sent)`` | `refuse_agent_profile`, `agent_cli.rs:641`; test `agent_msg_unresolved_profile_is_not_called_an_agent_profile` |
| Same agent-profile refusal, daemon side | ``error: profile '<name>' declares an agent block; agent sessions are only supported by `nono run` (D-14) (fail-secure: agent not launched)`` | `agent_daemon/control_loop.rs:58` |
| No active network proxy for the agent session | `Configuration parse error: agent sessions require an active network proxy with an allowlist covering the injected services` | `proxy_runtime.rs:708` |
| Empty network allowlist (strict filter required), CLI | `agent profile: agent sessions require a non-empty network allowlist; refusing to inject a key` | `validate_inject_allowlist`, `profile/agent.rs:616` |
| Empty network allowlist, proxy side | `Sandbox initialization failed: Failed to start proxy: Configuration error: agent sessions require a non-empty network allowlist` | `validate_session_allowlist`, `session_route.rs:236` |
| A profile route (or other non-session route) targets an injected service host, in any spelling or by a covering wildcard | `Sandbox initialization failed: Failed to start proxy: Configuration error: route '<prefix>' targets a session-injected service host` | `merge_session_routes`, `route.rs:361` |
| Unknown `agent_id` (only `liam` is known, A12) | `agent profile: agent.agent_id is not a known agent` | `validate_agent_config`, `profile/agent.rs:530` |
| `purpose_source` other than `launch_arg` | `agent profile: agent.purpose_source must be "launch_arg" (no other source is supported)` | `profile/agent.rs:534` |
| `key_ttl_seconds` 0 or above 86400 | `agent profile: agent.key_ttl_seconds must be between 1 and 86400` | `profile/agent.rs:540` |
| `user_key` empty, malformed, not an `env://NAME` URI, or any other scheme, including a pasted key and `keyring://`; the value is never shown | `agent profile: agent.user_key must be a credential URI using one of: env:// (the value is not shown)` | `user_key_refusal`, `profile/agent.rs:60`, `validate_user_key` `:79`; test `agent_user_key_scheme_allowlist` |
| Empty `inject_on` | `agent profile: agent.inject_on must name at least one service` | `profile/agent.rs:547` |
| `inject_on` or `services` key outside gateway/hometown/olive | `agent profile: agent.inject_on contains a service outside {gateway, hometown, olive}` / `agent profile: agent.services contains a key outside {gateway, hometown, olive}` | `profile/agent.rs:553`, `:563` |
| Services value is a wildcard, IP literal or not a plain domain | `agent profile: agent.services.<svc> must be a concrete domain, not a wildcard` / `... must be a plain domain name, not an IP literal` / `... is not a plain domain name (<class>)` | `profile/agent.rs:502-511` |
| No `agent.services.gateway` (A6) | `agent profile: agent.services.gateway is required (the exchange endpoint is derived from it)` | `profile/agent.rs:571` |
| `inject_on` service with no `services` entry | `agent profile: agent.inject_on names '<svc>' but agent.services has no entry for it` | `profile/agent.rs:577` |
| Injected FQDN not on the network allowlist, **including `gateway` when it is in `inject_on`** (B-IN-03) | `agent profile: agent.services.<svc> (<fqdn>) is not on the network allowlist; refusing to inject a key` | `validate_inject_allowlist`, `profile/agent.rs:647`; tests `agent_profile_allowlist_gateway_in_inject_on_checked`, `agent_profile_allowlist_gateway_not_in_inject_on_unchecked` |
| Malformed HKLM `AgentKeyExchangeUrl` | `Machine policy load failed: AgentKeyExchangeUrl must be https://<host>[...]` (or the other `validate_agent_key_exchange_url` reasons) | `machine_policy.rs:364-367` |
| User key cannot be loaded from its `env://` source (variable unset, empty, refused name): scheme only, the keystore text and the variable name are dropped; popeye is never contacted | `Startup self-attestation failed for layer AgentKeyInjection: agent profile: agent.user_key could not be loaded from its env:// source` | `load_user_key`, `agent_session.rs:421`; tests `agent_refusal_user_key_message_is_scheme_only`, `agent_refusal_missing_user_key_never_contacts_popeye` |
| `user_key` URI outside the allowed schemes reaching the mint step | `Startup self-attestation failed for layer AgentKeyInjection: agent profile: agent.user_key does not use an allowed credential scheme (the value is not shown)` | `load_user_key`, `agent_session.rs:421` |
| Popeye transport failure, timeout, non-2xx, redirect, malformed body, non-agent principal, different `agent_id`, different `purpose`, invalid `on_behalf_of` | `Startup self-attestation failed for layer AgentKeyInjection: agent key mint refused: <popeye transport error: ...| popeye request timed out | popeye returned HTTP <n> | popeye redirect refused | popeye response malformed | popeye returned a non-agent principal | popeye returned a different agent_id | popeye returned a different purpose | popeye on_behalf_of invalid>` | `agent_session.rs:178` (`mint_failed`), `agent_key.rs` (`AgentKeyError`) |
| Bad `key_id`, bad or out-of-range `expires_at` | `Startup self-attestation failed for layer AgentKeyInjection: popeye key_id is not a canonical lowercase UUID` / `popeye expires_at is not an RFC 3339 timestamp` / `... is before the unix epoch` / `... is not in the future` / `... is beyond the requested lifetime (+60 s)` | `validate_minted`, `agent_session.rs:387` |
| Unmeasured token arm selected for an agent session (B-CR-01) | `Startup self-attestation failed for layer AgentKeyInjection: agent sessions run only on a measured token arm (WriteRestricted); this launch selected <arm>` | `agent_arm_refusal`, `launch.rs:1991` |
| Gate: projections cannot be written, granted, sealed, held or verified; session id mismatch; chain write failed | `LayerAttestationFailed` for the agent session files, or for `EnforcementReceiptEmitter` when the chain write failed; child terminated | `launch.rs:2816`; `agent_record_write_failure_refuses_and_reconciles`, `agent_record_session_id_mismatch_refuses`, `agent_receipt_fail_chain_write_refuses_agent` |
| Allow-all entry (`*`) in the network allowlist, CLI (plan 126.1-26) | `agent profile: agent sessions refuse an allow-all allowlist entry ('*'); list the hosts the agent may reach; refusing to inject a key` | `validate_inject_allowlist`, `profile/agent.rs:616`; classifier `allow_entry_is_allow_all`, `net_filter.rs:418`; test `agent_allow_all_mirrors_agree` |
| Allow-all entry, empty list or malformed entry, proxy side | `Sandbox initialization failed: Failed to start proxy: Configuration error: agent sessions refuse an allow-all allowlist entry ('*'); list the hosts the agent may reach` (malformed entry: `...Configuration error: agent session allowlist entry is invalid: <error>`) | `validate_session_allowlist`, `session_route.rs:236`; test `session_reach_start_refuses_allow_all_before_binding` |
| Credential reference naming the user key's environment variable: a profile value or key (extends bases included), `--env-credential`, a reference in `--env-credential-map`, or `--audit-sign-key`; compared case-insensitively (plan 126.1-27) | `agent profile: <path> names the same source as agent.user_key; the user key may only be read by the agent-key exchange (the value is not shown)` where `<path>` is e.g. `env_credentials.<key>`, `network.custom_credentials.<tool>.credential_key`, `--env-credential`, `--env-credential-map`, `--audit-sign-key` (never the reference text). With no profile available, or a profile that cannot be serialised: `agent profile: the agent profile is not available to check credential references (fail-secure: not started)` / `agent profile: the resolved profile cannot be checked for user key reuse (fail-secure: not started)` | `refuse_user_key_reuse`, `profile/agent.rs:392`; tests `agent_user_key_reuse_*` |
| The user key's VALUE (any variable name), or an appended variable named like its source, in the child environment (plan 126.1-28) | `Sandbox initialization failed: agent session: a child environment variable carries the user key or names its source; refusing to start (the value is not shown)` | `check_agent_env_pair` `launch.rs:965`, `check_agent_env_final` `:995`; tests `agent_user_key_value_*` |
| A static route credential equals the user key (plan 126.1-28) | `Sandbox initialization failed: Failed to start proxy: Configuration error: a route credential carries the agent session's user key; refusing to start the session proxy (the value is not shown)` | `refuse_user_key_credentials`, `session_route.rs:183`; test `session_user_key_value_route_credential_refused` |
| `agent` inside any `platform_overrides.<os>` slot, in the named file or any base, at parse time (plan 126.1-24) | `agent is not allowed inside platform_overrides (the agent block is top-level only)` (a base: `base profile '<name>' carries an agent block inside platform_overrides.<os>; the agent block may only be declared at the top level of the extending profile (the agent key contract is not inheritable)`) | `PlatformOverride::deserialize` `profile/mod.rs:3048`; `reject_agent_in_base` `:4371`; `apply_platform_overrides` `:4663` |
| Final resolved profile's agent block differs from the top-level block of the one file named (plan 126.1-24) | `profile '<name>': the agent block of the resolved profile differs from the block declared in the named file; agent blocks are not inheritable and not overridable (fail-secure: not started)` | `check_agent_provenance`, `profile/mod.rs:4398`; test `agent_provenance_final_invariant` |
| Explicit-file agent profile given as a relative path (plan 126.1-25) | `profile '<value>': a profile with an agent block must be given as an absolute path (a relative path resolves against the working directory, which an agent session can write); pass the full path, or place the profile in the user profile directory and use its name (fail-secure: not started)` | `locate_agent_profile_file`, `profile/mod.rs:3273`; test `agent_origin_relative_explicit_refused` |
| Agent profile that is a link (symlink, junction, reparse point), whose directory is a link, or that resolves into the package store | `profile '<name>': a profile with an agent block must be a regular file, not a link (symlink, junction or reparse point); point --profile at the real file` / `...the directory holding a profile with an agent block must not be a link (symlink, junction or reparse point); use the real directory path` / `...a profile with an agent block must not resolve into the package store (pack content cannot choose where the user key is sent); copy it to the user profile directory instead` (each ending `(fail-secure: not started)`) | `locate_agent_profile_file`, `profile/mod.rs:3273`; test `agent_origin_link_refused`, `agent_origin_pack_store_path_refused` |
| Explicit-file agent profile not directly inside the locked-down profile directory, or that directory/file/ancestors fail the owner and DACL test (Windows, plan 126.1-25) | `profile '<name>': a profile with an agent block is trusted only from a locked-down directory (<reason>); the profile directory must be created and owned by Administrators, from an elevated shell, then locked down: icacls C:\ProgramData\nono\profiles /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX" (fail-secure: not started)`, where `<reason>` is `it must be a file directly inside <dir>, found <path>`, or names the file, the directory or an ancestor and the owner or the trustee holding write-class rights | `read_trusted_profile`, `profile/agent_acl.rs:294`; tests `agent_acl_*` |
| Ancestor of the profile directory fails the owner or DACL test (plan 126.1-43, R3-B-WR-05) | ``profile '<name>': a profile with an agent block is trusted only from a locked-down directory (ancestor <path>: <reason>); the directory <anc> (an ancestor of the profile directory) must be owned by Administrators and not writable by other users; from an ELEVATED shell run: takeown /F <anc> /A ; icacls <anc> /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX" ; icacls <anc> /grant "*S-1-5-32-545:(CI)(WD,AD)" (fail-secure: not started)``. When the receipt sink lies under that ancestor the remedy continues, before the closing parenthesis, `` ; keep the receipt sink usable by the non-elevated receipt writer: (if <sink> does not exist yet: mkdir <sink>) ; icacls <sink> /grant "*S-1-5-32-545:(OI)(CI)(M,WDAC,WO)"``. For a volume root or a direct child of it (`C:\`, `C:\ProgramData`, `C:\Windows`) the remedy is instead `the system directory <anc> fails the ancestor rule; restore its stock owner and ACL from an elevated shell (do not re-own system directories with takeown) and re-run`. The paths in the remedy have the `\\?\` prefix removed (takeown and icacls reject it); the `ancestor <path>:` clause keeps the verbatim path. A failing profile object (file or directory) keeps the previous row's remedy | `refuse`, `refuse_with_sink`, `ancestor_setup_hint`, `profile/agent_acl.rs:261`, `:265`, `:220`; tests `agent_acl_ancestor_hint_names_ancestor`, `agent_acl_ancestor_hint_keeps_sink_rights`, `agent_acl_ancestor_hint_passes_ancestor_rule`, `agent_acl_ancestor_hint_system_directory_not_reowned`; live (ignored) `agent_acl_live_user_owned_ancestor_named`, `agent_acl_live_scratch_root` |
| Agent block together with `extends`, `session_hooks.before` or `.after`, a non-empty `hooks`, `packs`, or a dynamic token (`@provider:query`) in any of 19 path lists, at the top level or in ANY `platform_overrides.<os>` block (plan 126.1-35, R3-B-CR-02, R3-B-WR-04) | `Profile parse error: profile '<path or bytes>': an agent profile must be self-contained: <field path> is not allowed in a profile with an agent block (no extends, hooks, packs or dynamic tokens; fail-secure: not started)`. `<field path>` is e.g. `extends`, `session_hooks.before`, `hooks`, `packs`, `platform_overrides.windows.session_hooks.before`; for a dynamic token it is followed by ` (dynamic token)`, e.g. `filesystem.read (dynamic token)`. The message names the field path, never a value | `self_contained_refusal`, `check_self_contained`, `validate_agent_profile_self_contained`, `profile/mod.rs:3900` / `:3824`; tests `agent_self_contained_*` (11) |
| Agent block together with a template token outside the built-ins (a bare `$NAME`, `${...}` or `%NAME%`) in any string value or object key, at the top level, in the agent block or in any `platform_overrides.<os>` block (plan 126.1-36, R3-B-CR-01) | `Profile parse error: profile '<path or bytes>': an agent profile must be self-contained: <field path>: a non-built-in environment template is not allowed (only $WORKDIR, $HOME, $TMPDIR, $UID, $XDG_*, $NONO_CONFIG, $NONO_PACKAGES and a leading ~; fail-secure: not started)`. `<field path>` is e.g. `filesystem.read[0]`, `environment.set_vars.<key>`, `platform_overrides.windows.filesystem.read[0]`; a matching object KEY is reported as `<parent>.<key>` literally, the key text is never echoed; the variable's name and value are never shown | `check_agent_templates`, `profile/mod.rs:3842`; classifier `non_builtin_template_tokens`, `policy.rs:456`; `BUILTIN_TEMPLATE_VARS`, `profile/mod.rs:5350`; tests `agent_template_*`, `template_tokens_*`, `agent_cli_template_*` (built binary) |
| The same condition reaching path expansion of an agent profile (second line of defence; plan 126.1-36) | `Profile parse error: profile path template rejected: a non-built-in environment template in an agent profile (fail-secure: not started)` | `expand_profile_path`, `capability_ext.rs:145`; tests `expand_profile_path_agent_refuses_without_lookup`, `from_profile_agent_env_template_refused_even_without_parse_rule` |
| Any profile (not only agent): an error building a capability for a path whose template reads the environment (plan 126.1-36) | `Configuration parse error: Profile path template '<template>' was rejected (the expanded path is not shown because the template reads the environment)`. The skip warning for the same kind of path now ends with the template instead of the expanded path | `shield_env_template`, `profile_path_display`, `capability_ext.rs:180`, `:169`; tests `profile_path_display_template_when_env_sourced`, `shield_env_template_hides_the_expanded_path_only_for_env_templates` |
| Agent profile under the session's working directory or under a Write/ReadWrite grant (plan 126.1-25) | `agent profile: profile '<path>' declares an agent block but lies under the working directory '<dir>', which a child can write; use an absolute path outside the session's writable directories, or place the profile in the user profile directory (fail-secure: not started)` / `...but lies under '<grant>', which this session grants write access to; a child could rewrite it before the next run; ...` | `validate_agent_profile_location`, `profile/agent.rs:245`; tests `agent_origin_writable_grant_refused`, `agent_origin_workdir_refused` |
| A write or read-write capability handle requested for a path inside the receipt sink (any session) | `Sandbox initialization failed: Windows supervisor refused a write handle inside the receipt sink` | `open_windows_supervisor_path`, `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:1406` |

**Proxy responses (HTTP, to the child).** These are wire responses, not process errors.

| Condition | Response | Source |
|---|---|---|
| Any malformed request header block (section 3 (e)), or a forward-HTTP `Host` that differs from the request-target authority | `HTTP/1.1 400 Bad Request`, `Content-Length: 0`, `Connection: close` | `server.rs:1921` |
| Request line, header block or body not received within the deadline | `HTTP/1.1 408 Request Timeout`, `Content-Length: 0`, `Connection: close` | `server.rs:1751`, `reverse.rs:51` |
| Request line over 8 KiB without a line feed (plan 126.1-31) | `HTTP/1.1 414 URI Too Long`, `Content-Length: 0`, `Connection: close`; audited `MalformedRequest`; bounded drain | `server.rs:1757`, `:1902` |
| Header block over 64 KiB, or one header line with no line feed within the budget (plan 126.1-31) | `HTTP/1.1 431 Request Header Fields Too Large`, `Content-Length: 0`, `Connection: close`; audited `MalformedRequest`; bounded drain | `server.rs:47`, `:1902` |
| Request line that is not strict `METHOD SP target SP HTTP/1.0` or `HTTP/1.1`, or non-UTF-8 head bytes, on CONNECT, forward or reverse (plan 126.1-31) | `HTTP/1.1 400 Bad Request`, `Content-Length: 0`, `Connection: close`; audited `MalformedRequest` | `parse_request_line_strict`, `http_headers.rs:269`; `refuse_malformed`, `server.rs:1921` |
| Body over the size limit | `413` | `body_or_refuse`, `reverse.rs` |
| Wrong or missing session token, or an expired key | `401` | `reverse.rs`, `deny_session_expired` `:245` |
| CONNECT or forward HTTP to an injected host, or to a malformed host in an agent session | `403` | `server.rs:1049` |

Tests: `agent_profile_*`, `agent_launch_refuses_*` (client and daemon),
`agent_launch_refusal_is_placed_before_launch_in_handle_launch`, `agent_refusal_*`, the nine
`agent_refusal_e2e_*` modes, `agent_msg_*`, and the built-binary tests in
`crates/nono-cli/tests/agent_session_cli.rs` (5; plan 126.1-25 added the explicit-file refusal test).

The remediation code attached to every `LayerAttestationFailed`, including a mint refusal, is
`ClearStaleLayerResidue` (`error.rs:552`, open item WR-14). For a mint refusal there is no stale
residue; the operative information is the reason string.

---

## 6. Spec deviations and trust model

### 6.1 D-01: injection uses per-service reverse routes, not CONNECT-host matching

**To the spec owner.** NONO v0.4.2 section 3 says matching "is on the exact host the child connects to
through the proxy (CONNECT host, case-insensitive, no wildcard)". That is not what was built. The
fork's nono-proxy does not terminate TLS: a CONNECT is a blind tunnel and the upstream TLS-interception
code is not ported (`ProxyHandle::intercept_ca_path` returns `None`, `server.rs:149`). A proxy that
cannot see inside the tunnel cannot add a header to it. Injection therefore happens on plain-HTTP
reverse routes on loopback, one per `inject_on` service, at `/svc/<service_id>`
(`session_route.rs:1-21`). To keep the injecting route the only path to those services, CONNECT and
forward HTTP to an injected FQDN are refused in every host spelling (section 3 (c)). The spec's
security intent holds for every request the proxy can see: the agent key is attached only to requests
for the declared services and the user key never reaches child traffic. The mechanism differs.

**Residual (A-WR-01 deferred sub-item (d), accepted, T-126.1-80).** A CONNECT is a blind tunnel, so
the proxy cannot see the SNI inside it. An allowlisted name, or an allowlisted IP literal, that fronts
the same service as an injected FQDN reaches that service through the tunnel without the agent key
being attached and without being attributed to the injecting route. Resolving the injected FQDNs at
session start to compare address sets was rejected (launch latency on every session, false refusals on
shared CDN frontends), and refusing wildcard allowlist entries is an operator policy call
(`agent_profile_allowlist_wildcard_entry_allows` pins the current behaviour). **Operator mitigation:**
list the hosts next to injected services as exact entries, never as wildcards over the service zone,
and never allowlist IP literals for agent sessions. The fixed halves of the class are the empty
allowlist, the gateway-in-`inject_on` check, forward-HTTP `Host` pinning (section 3 (e)) and profile
routes to injected hosts (section 3 (c)).

**To the Liam owner (change control).** Liam must:

1. read `NONO_SERVICE_<NAME>_URL` for each service it calls, and send requests to that URL plus the
   upstream path, not to `https://<service FQDN>` through `HTTPS_PROXY`;
2. authenticate to the local route with `Authorization: Bearer <NONO_PROXY_TOKEN>`, never a service key;
3. expect a 403 if it tries `CONNECT <injected FQDN>` through `HTTPS_PROXY`;
4. put `env://NAME` in `agent.user_key` (section 6.4) and an allowlist that is non-empty and lists
   every injected FQDN, `gateway` included when `gateway` is in `inject_on`.

### 6.2 D-06 directory ACL, and what protects the records from the child (A7, A14, B-WR-01)

The per-session directory DACL grants the supervisor user read, create-file, delete-child and traverse
(`DIR_SUPERVISOR_EXTRA`, `agent_session_files.rs:66`), so `.end.json` can be written after the child
exits. The literal D-06 wording is "owner read".

**The child shares the supervisor's user SID.** The earlier statement "No SID the child runs as
receives any write-class right on the directory or any file" was misleading and is withdrawn: the
child is the same user as the supervisor, so a DACL that lists the user SID cannot by itself keep the
child out. The protection is the combination below, and it is measured for the `WriteRestricted` arm
only (the only arm an agent session may use, section 1):

1. **The `WriteRestricted` token.** Its restricted-SID access check removes write-class rights on the
   record files and on the directory, so the child cannot append to either record, create a file in the
   session directory (including `<sid>.end.json`), or re-ACL them through a grant.
2. **OWNER RIGHTS ACEs.** Windows gives an object's owner an implicit READ_CONTROL and WRITE_DAC. An
   `OW` (`S-1-3-4`, `OWNER_RIGHTS_SID`) ACE replaces that implicit grant with exactly its own mask
   (spike A14, `protected_dacl_owner_rights_strips_owner_write_dac`). Every record file carries
   `(A;;FR;;;OW)` from creation; the directory is sealed last, after every grant and before the child
   resumes, with `OW` holding read, add-file, delete-child and traverse but neither WRITE_DAC nor
   WRITE_OWNER. A second `seal`, or a grant after the seal, is refused (`SessionDir::seal`,
   `agent_session_files.rs:512`; `grant_child_read`, `:479`). Clones of `SessionDir` share one
   grant and seal state (`Arc<Mutex<..>>`, plan 126.1-30), so the reconcile after the seal sees the
   sealed state and its rewritten projection still passes the structural check. Because `OW` is applied at creation and at
   the final seal, no later re-grant exists for it to break.
3. **The supervisor's record hold.** DELETE and FILE_DELETE_CHILD are **not** covered by the
   restricted-SID pass: the plan 126.1-19 live probe showed a `WriteRestricted` child deleting both
   record files when only the DACL protected them. The supervisor therefore opens both files with
   `FILE_SHARE_READ` only and keeps the handles until the JOB IS EMPTY (`hold_records`,
   `agent_session_files.rs:540`, share mode at `:602`; `RecordHold`; the lifetime rule is in section 1,
   plan 126.1-29: terminate the job, wait up to 5 s for zero active processes, then release; on a
   timeout the hold is leaked until the supervisor exits). While the hold lives, any open
   that asks for DELETE or write fails with a sharing violation (`agent_files_acl_record_hold_blocks_delete`),
   so the records cannot be deleted or renamed. **The hold is the only thing standing between the child
   and a delete or rename**, and it now outlives every process in the job: the round-1 hold was tied to
   the main child, so a grandchild could delete the records after the main child exited (live probe
   `agent_files_acl_live_grandchild`). If the supervisor is hard-killed (TerminateProcess, crash, power
   loss) the handles close with it; the only remaining guard is the job object's kill-on-close of the
   child, so a child could delete its records in the window between the supervisor's death and its own
   termination.
4. **A structural check.** After the grants and the seal the gate runs `verify_record_dacls`
   (`agent_session_files.rs:558`, `check_record_dacls` `:632`), a trustee allowlist: the DACL must be
   protected, hold only allow and deny ACEs without inheritance flags, and name only SYSTEM,
   Administrators, the user, `OW` and the declared child SIDs, each within its maximum mask; `OW` is
   required on every file and on the sealed directory; the directory may hold only the three record
   names; an empty child-SID list is refused. Trustee aliases are resolved to SIDs before they are compared
   (plan 126.1-30, R2-B-IN-02; `resolve_trustee_sid`, `agent_session_files.rs:693`, `trustee_max_mask`
   `:754`): `SY`, `BA`, `OW` and literal SIDs as is, the built-in Administrator alias `LA` through
   `ConvertStringSidToSidW`, so a supervisor running as the built-in Administrator is accepted; `LG`
   (Guest) is refused by name and any alias that does not resolve is a refusal (tests
   `agent_files_trustee_alias_resolved`, `agent_files_trustee_alias_message`). The launch is refused if
   any check fails. (This replaces
   `verify_no_child_write`, which could not see the SIDs the child writes through, B-WR-01.)
5. **A foreign `.end.json`.** If `<sid>.end.json` already exists when the supervisor writes it, the
   file is moved aside as `.end.json.foreign` (then `.foreign.1`, ...) with `nono_security` logging, and
   the genuine record is written (`write_end_record`, `agent_session.rs:798`; on the console and panic paths
   the quarantine is silent, the `.foreign` file being the evidence).
6. **No write handle into the sink.** A Write or ReadWrite capability request inside
   `%ProgramData%\nono\receipts` is refused for every session, before and after the open
   (`open_windows_supervisor_path`, `supervisor.rs:1406`). Residual: a hard link to a sink file from
   outside the sink resolves to its outside name; the sink chain files carry a DENY ACE for the session
   SID, so the child cannot create such a link itself.

**What the records guarantee.** Read-only to the child, not re-ACLable, not deletable or renamable
while the supervisor lives, and not plantable (creating a file needs FILE_ADD_FILE, which the
restricted pass denies). Evidence: the live probe `agent_files_acl_live` (section 7). Reconciliation
with spike A14: A14 measured that an `OW` ACE strips the owner's implicit WRITE_DAC, which is why the
first design rejected `OW`; plan 126.1-19 uses that effect on purpose, applying `OW` to the files at
creation and to the directory at the seal so that no supervisor re-grant is needed afterwards.

### 6.3 `agent.services.gateway` is required, and checked when it is injected (A6, B-IN-03)

The exchange endpoint is derived from the gateway FQDN, so every agent profile needs a
`services.gateway` entry, even when `gateway` is not in `inject_on` (`profile/agent.rs:571`). The
gateway is checked against the network allowlist **whenever it is in `inject_on`**, like every other
injected service (`validate_inject_allowlist`, `profile/agent.rs:616`; test
`agent_profile_allowlist_gateway_in_inject_on_checked`). When it is not in `inject_on` it is only the
exchange endpoint, contacted by the supervisor's own client, and is not checked
(`agent_profile_allowlist_gateway_not_in_inject_on_unchecked`). The earlier behaviour (a gateway in
`inject_on` with an unlisted FQDN launched and then failed at the upstream leg) is gone.

### 6.4 Profile field names, the user key source and the profile origin rule

nono profiles are JSON with `additionalProperties: false`. The spec's `[agent]` / `[agent.services]`
TOML is translated to an `agent` object (`AgentConfig`, `profile/agent.rs`, schema `$def`
`AgentConfig` in `crates/nono-cli/data/nono-profile.schema.json`). Two fields are nono additions:
`user_key` (credential URI of the user key, D-08) and `profile_version` (u32, written to
`AgentSessionRecord.profile_version`). Example, as used by the profile tests (`write_agent_profile`,
`crates/nono-cli/src/profile/mod.rs`):

```json
"agent": {
  "agent_id": "liam",
  "purpose_source": "launch_arg",
  "key_ttl_seconds": 3600,
  "inject_on": ["hometown", "olive"],
  "services": {
    "gateway": "gateway.example.com",
    "hometown": "hometown.example.com",
    "olive": "olive.example.com"
  },
  "user_key": "env://AGENT_USER_KEY",
  "profile_version": 1
}
```

**`user_key` schemes (plan 126.1-21, B-WR-06).** `AGENT_USER_KEY_SCHEMES = ["env://"]`
(`profile/agent.rs:56`, pinned by `agent_user_key_schemes_pinned_to_measurement`; every listed scheme
must also have a body rule in `validate_user_key`, pinned by `agent_user_key_every_scheme_has_body_rule`,
plan 126.1-26). The reference and value refusals for the same variable are in section 2. The body must be
`NAME` matching `[A-Za-z_][A-Za-z0-9_]*` and must pass the keystore's dangerous-name check
(for example `LD_PRELOAD` is refused). `keyring://` is **excluded by measurement**:
`agent_user_key_keyring_live` (2026-10-23, non-elevated Windows 11 host) created a throwaway
Credential Manager entry and ran a real child on the production path and arm
(`execute_direct` -> `spawn_windows_child`, gate passed, `WriteRestricted`). The child read the entry
(`credread=ok blob_bytes=72`); both positive controls (supervisor read, unconfined probe) also read
it. D-08 forbids granting the key's source to the child, so `keyring://` cannot be used. `env://` is
kept because the variable is removed from the child's environment (`denied_env_for`). The supervisor
needs the variable in its own environment at launch. A key-load failure is reported by scheme only
(section 5). Per-user secret stores other than Credential Manager (DPAPI-protected data, for example)
were not measured: what else a same-user `WriteRestricted` child can read is open (section 8).

**Origin rule (plan 126.1-21, B-WR-10 / B-WR-09; tightened by plans 126.1-24 and 126.1-25).** `nono
run` honours an agent block only from a profile the local user authored: the user profile directory or
an explicit file path (`ProfileOrigin::UserProfileDir`, `ExplicitFile`; `may_carry_agent`,
`profile/mod.rs:3209`, no wildcard arm). A pack store profile, a registry pack and the built-in policy
are refused (`check_agent_block`, `profile/mod.rs:3331`), because the agent block chooses where the user
key is sent (the gateway) and where it is read from. A built-in agent block is not dropped silently: the
policy forwards it and the origin rule then refuses it (tests `agent_profile_origin_matrix`,
`agent_profile_builtin_block_forwarded`, `agent_profile_builtin_three_consumers_agree`). Inspection
commands (`load_profile_for_inspection`) can still read the block. A profile that cannot be resolved is
treated as an agent profile by the launch-shape checks and never auto-pulls a registry pack
(`profile_agent_status`, `agent_profile_status_fails_closed`), except for the detached-preflight
deferral in section 1.

**Provenance: top level of the one file named (plan 126.1-24, R2-B-CR-01, R2-B-WR-01).** The agent
block that reaches the launcher is checked on the FINAL profile, after `extends`, `merge_profiles` and
`apply_platform_overrides`, to be equal to the block declared at the top level of the one file the user
named (`check_agent_provenance`, `profile/mod.rs:4398`, called from `load_profile_with_context`,
`:3388`, with the raw top-level agent of the named file read before `extends` resolution). Every other
spelling is closed: an `agent` key inside `platform_overrides.<os>` is refused at parse time in every
slot and every file at any depth (`PlatformOverride::deserialize`, `:3048`); a base profile carrying an
agent block, directly or in its override slots, is refused (`reject_agent_in_base`, `:4371`);
`apply_platform_overrides` (`:4663`) refuses a programmatically built override that carries one and puts
the profile's own block back after the merge, so an OS override without an agent block no longer deletes
the user's block. A discovery test fails when any new production site sets an agent field
(`agent_provenance_discovery_every_assignment`, with `agent_provenance_discovery_non_vacuous`). Tests:
`agent_provenance_override_slot_rejected_at_parse`, `agent_provenance_base_override_refused`,
`agent_provenance_override_keeps_user_block`, `agent_provenance_programmatic_override_refused`,
`agent_provenance_final_invariant`, `agent_provenance_depth_two`, `agent_provenance_matrix`. The
invariant applies to inspection too. For non-file origins the authored value is the profile's own block
(trivially equal; `check_agent_block` already refuses them).

**Self-contained agent profiles (plan 126.1-35, R3-B-CR-02 and R3-B-WR-04).** A profile file that declares
an `agent` block must be a single self-contained file. It is refused when it is parsed if it declares
any of: `extends` (a base); `session_hooks.before` or `.after`; a non-empty `hooks` map; `packs`; or a
dynamic token (`@provider:query`, `dynamic_tokens::is_dynamic_token`) in any of 19 path lists
(`filesystem.allow`, `read`, `write`, `allow_file`, `read_file`, `write_file`, `unix_socket`,
`unix_socket_bind`, `unix_socket_dir`, `unix_socket_dir_bind`, `unix_socket_subtree`,
`unix_socket_subtree_bind`, `deny`, `bypass_protection`, and `policy.add_allow_read`,
`add_allow_write`, `add_allow_readwrite`, `add_deny_access`, `bypass_protection`). Each is checked at
the top level AND in each of `platform_overrides.macos`, `.linux` and `.windows`, not only the host's
block. The rule is `validate_agent_profile_self_contained` (`profile/mod.rs:3824`), which calls
`check_self_contained` (`:3900`); that function destructures `Profile`, `FilesystemConfig` and
`PolicyPatchConfig` exhaustively (no `..`), so adding a field without classifying it fails to compile
(E0027). It is the FIRST validator after the typed deserialize in both parse entry points
(`parse_profile_text` with the path as the label, `parse_profile_bytes` with `bytes`), so it runs before
any base is read, before the ACL read, before capabilities are built and before anything is logged.
Its message is in section 5; it names a field path, never a value. Discovery tests ask, for every
hook-resolution site and every profile parse site in production code, whether an agent profile can
reach it, against reasoned allowlists that fail when stale:
`agent_self_contained_hook_sites_allowlisted` and `agent_self_contained_parse_sites_covered` (they
reuse the plan 24 production-region splitter). Other tests: `agent_self_contained_both_entry_points`
(a table of more than 25 rows through both entry points, every hook-shaped field in each OS block
included), `agent_self_contained_extends_refused`, `_session_hooks_refused`, `_hooks_map_refused`,
`_packs_refused`, `_dynamic_token_refused`, `_liam_shape_parses`, `_non_agent_unchanged`,
`_no_value_in_message`. The built binary refuses the three shapes, and the operator script
`scripts/uat-126.1-r3-profile-controls.ps1` runs them against the real binary with a sentinel.

**The mechanism behind "pack content cannot choose where the user key is sent" (R3-B-CR-02).** That
sentence is in the refusal message for a pack-store path (section 5). It was not true while `extends`
and `session_hooks` were allowed: a base, a pack included, could contribute a session hook, and a
session hook runs as an unsandboxed host process of the same user while the user key sits in the
supervisor's environment. It is true now because three things hold together: (1) an agent block is
honoured only from a local user profile origin (`may_carry_agent`); (2) that file is self-contained,
so no pack, base, hook, pack hook or dynamic-token provider contributes to a launch that holds the
user key; (3) a path that resolves into the package store is refused. What the rule does not
constrain: the operator's own command line and environment, and the content of the one authoring
file, are trusted by definition (the file chooses where the key is sent). A hook the operator wants
has to be run outside the agent profile.

**Template tokens (plan 126.1-36, R3-B-CR-01).** `policy::expand_env_vars` replaces any bare `$NAME`
with the supervisor's environment variable of that name, so a path such as `C:\x\$LIAM_USER_KEY` read
the user key's variable, and the reference walk of section 2 did not know that spelling. A profile
with an agent block may now name only nono's own variables: `BUILTIN_TEMPLATE_VARS`
(`profile/mod.rs:5350`) = `WORKDIR`, `TMPDIR`, `UID`, `HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`,
`XDG_STATE_HOME`, `XDG_CACHE_HOME`, `XDG_RUNTIME_DIR`, `NONO_CONFIG`, `NONO_PACKAGES`, plus a leading
`~` (exact and case-sensitive; a test compares the list with the `"$NAME"` literals in the body of
`expand_vars`). Anything else, in any string value OR object key of the profile (top level, the agent
block, every `platform_overrides.<os>` block), is refused at parse (`check_agent_templates`, `:3842`,
over `serde_json::to_value(profile)`; a serialisation error refuses too): a bare `$NAME` outside the
list, any `${...}`, and any `%NAME%` (`%[A-Za-z_][A-Za-z0-9_]*%`; a `%20`-style escape, whose name
starts with a digit, is not a token). The classifier (`non_builtin_template_tokens`, `policy.rs:456`)
drives `substitute_vars` itself with a recording lookup, so tokenisation is the expander's own and
never reads the environment. Second line of defence: for an agent profile `expand_profile_path`
(`capability_ext.rs:145`) refuses a non-built-in template before any lookup and never calls
`expand_env_vars`, so even `$HOME` in an agent profile is nono's validated home, not a raw `HOME`
environment variable. All 8 callers pass `profile.agent.is_some()`, and `expansion_sites_allowlisted`
fails on any new production caller of `policy::expand_env_vars` (14 reasoned entries).

Display, for ALL profiles: a path template that reads the environment is printed as the TEMPLATE in
warn, info and debug lines and in errors, never as the expanded value (`profile_path_display`,
`capability_ext.rs:169`; `shield_env_template`, `:180`). Built-in-only templates keep the expanded
path. The shielded error is a `ConfigParse` and loses the original error variant, which matters only
for environment-sourced templates. Tests: `agent_template_refused_rows` (7 spellings in 9 placements
through both entry points, `agent.services` value and key included), `agent_template_builtins_allowed`,
`agent_template_liam_shape_parses`, `agent_template_non_agent_unchanged`,
`template_tokens_tokenize_like_substitute_vars` (26-row hand-written oracle),
`template_tokens_classes_and_builtin_exactness`, `template_tokens_builtin_set_matches_expand_vars`,
`profile_path_display_template_when_env_sourced`, `expand_profile_path_agent_refuses_without_lookup`,
`from_profile_agent_env_template_refused_even_without_parse_rule`, and, against the built binary,
`agent_cli_template_sentinel_refused_without_output` (neither the sentinel nor the variable name
appears in stdout, stderr or the log file) and `agent_cli_template_non_agent_prints_template`.

**Residuals of the template rule (accepted).**

- A literal `%NAME%` anywhere in an agent profile, for example a URL in `meta.description` that
  contains `%E2%80%99`, is refused by design: `%E2%` is a token, and `%80%99` is not only because a
  name cannot start with a digit.
- The capability banner still lists the expanded absolute path of a GRANTED environment-sourced path
  for a NON-agent profile (the grant is real; only the skip, warn, info, debug and error lines changed).
  An agent profile cannot reach it, because it cannot name an environment-sourced path.
- `FsCapability::new_dir` / `new_file` errors other than PathNotFound are shielded at the profile sites
  only; a path given by a CLI flag is not an environment-sourced template and is untouched.
- The core library still debug-logs the name of an `env://` variable on a successful load (deferred
  item 3 of plan 21). The template rule does not change that.

**Where the file may live (plan 126.1-25, R2-B-WR-04, R2-B-IN-03, with the operator amendment of
2026-10-23).** `Profile.agent_source` (`profile/mod.rs:2823`, never serialised) records the canonical
file that authored the block; only the resolver sets it. For a launcher, when the named file declares an
agent block, `locate_agent_profile_file` (`profile/mod.rs:3273`) requires, for an explicit file, an
ABSOLUTE path as typed (`liam.json`, `.\liam.json`, `sub/liam.json`, `\x.json` and `C:x.json` are
refused); that the leaf is a regular file and not a symlink, junction or reparse point; that its
immediate parent directory is not a link; and that the canonical path is not under the package store
and no link resolves into it. `validate_agent_profile_location` (`profile/agent.rs:245`, called at both
launch sites right after `resolve_run_agent_launch`) then refuses a profile that lies under the
session's working directory or under any Write or ReadWrite directory grant, or equals a Write or
ReadWrite file grant (component comparison on canonical paths, never string prefixes), and refuses a
block with no recorded source. Agent launches exist only on Windows, so the ACL layer below is
Windows-only (`profile/agent_acl.rs`).

For an EXPLICIT-FILE agent profile on Windows the rule is stricter and fixed:

1. The canonical parent must be exactly `C:\ProgramData\nono\profiles` (the known-folder ProgramData
   path, never an environment variable; `agent_profile_home`, `agent_acl.rs:178`; `parent_is_home`,
   `:284`). No other directory is accepted, however it is locked down.
2. The file's owner, and the owner of the directory and of every ancestor to the volume root, must be
   SYSTEM, Administrators or TrustedInstaller (an owner holds an implicit WRITE_DAC).
3. On the file and on the directory, no trustee other than SYSTEM, Administrators and TrustedInstaller
   may hold any write-class right (`OBJECT_WRITE_CLASS`, `agent_acl.rs:51`: write data and add file,
   append and add subdirectory, write EA, delete child, write attributes, DELETE, WRITE_DAC,
   WRITE_OWNER, generic write and generic all), so other trustees may read and execute only; any
   CREATOR OWNER or OWNER RIGHTS allow ACE is refused outright. Inherit-only ACEs are skipped, deny
   ACEs are ignored (stricter), and a missing DACL, a NULL DACL or an unsupported ACE type is refused.
4. On every ancestor, no non-admin trustee may hold DELETE, WRITE_DAC, WRITE_OWNER, generic write,
   generic all or FILE_DELETE_CHILD (`ANCESTOR_WRITE_CLASS`, `agent_acl.rs:71`); ADD_FILE,
   ADD_SUBDIRECTORY, WRITE_EA and WRITE_ATTRIBUTES are tolerated because stock `C:\` and
   `C:\ProgramData` grant them to Users and they cannot rename, delete, re-ACL or re-own a link already
   in the chain (`agent_acl_live_stock_ancestors_accepted`).
5. ONE handle: the file is opened once (`FILE_SHARE_READ` only, `FILE_FLAG_OPEN_REPARSE_POINT`), a
   reparse or non-regular result is refused, the handle's final path must equal the canonical path, the
   owner and DACL are read from that handle, and the profile text is read from that same handle
   (`open_and_check`, `agent_acl.rs:321`). The resolver re-parses that text and refuses if the re-parsed
   agent block differs from the first parse. One rights classifier serves the file, the directory and
   the ancestors (`classify_owner_dacl`, `agent_acl.rs:119`). A cloud-placeholder (OneDrive) file or
   directory is a reparse point and is refused.

Refusals always carry the setup instruction (section 5), and since plan 126.1-43 an ANCESTOR that fails the
rule is named, with a remedy for that object (R3-B-WR-05).

**Operator setup** (once, from an ELEVATED PowerShell). `C:\ProgramData\nono` ITSELF must meet the
ancestor rule (points 2 and 4 above), not only `C:\ProgramData\nono\profiles`. `C:\ProgramData` lets
Users create subfolders, and a folder a user creates there is OWNED BY THAT USER. The receipt sink
`C:\ProgramData\nono\receipts` is created by the non-elevated supervisor (`create_dir_all`, the first agent
session included), so a host on which any receipt-emitting nono session ran before this setup has a
user-owned `C:\ProgramData\nono`. The ancestor rule then refuses every explicit agent profile, correctly
(that owner could rename `profiles`), and the earlier instruction, which only locked `profiles`, did not
clear the refusal. On such a host:

1. `takeown /F C:\ProgramData\nono /A`, then
   `icacls C:\ProgramData\nono /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX"`,
   then `icacls C:\ProgramData\nono /grant "*S-1-5-32-545:(CI)(WD,AD)"` (Users keep create-file and
   create-subdirectory, which the ancestor rule tolerates, so the non-elevated supervisor can still
   create `receipts` and the session directories).
2. Keep the receipt sink usable by the non-elevated receipt writer: `mkdir C:\ProgramData\nono\receipts` if
   it does not exist, then
   `icacls C:\ProgramData\nono\receipts /grant "*S-1-5-32-545:(OI)(CI)(M,WDAC,WO)"` (modify, plus WRITE_DAC
   for the per-session DENY ACE and WRITE_OWNER for the label; the Owner does not hold WRITE_OWNER
   implicitly).
3. Create `C:\ProgramData\nono\profiles` (the elevated shell makes Administrators the owner) and lock it
   down with
   `icacls C:\ProgramData\nono\profiles /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX"`
   (SYSTEM full, Administrators full, Users read and execute, no CREATOR OWNER entry, and the directory
   must not be a reparse point).
4. Copy the profile in from the same elevated shell so the file inherits the locked ACL and an
   Administrators owner, and pass its absolute path to `--profile`. A profile created from a
   non-elevated shell is refused.

`C:\` and `C:\ProgramData` are system directories: the code never prints `takeown` for a volume root or a
direct child of it; it says to restore the stock owner and ACL. The commands above are what the code
prints (`ancestor_setup_hint`, `agent_acl.rs:220`) and what `agent_acl_ancestor_hint_*` pin. On the
operator's own host `C:\ProgramData\nono` was already owned by Administrators with a protected DACL
when plan 126.1-43 inspected it read-only, so the live effect of steps 1 and 2 is exercised on a scratch
tree only (the plan 126.1-44 operator UAT, recorded in `126.1-UAT.md`). Tests: `agent_origin_*` (15 with the plan 27
tests), `agent_acl_operator_exact_acl_accepted`, `agent_acl_default_inherited_programdata_acl_refused`,
`agent_acl_user_owned_refused`, `agent_acl_creator_owner_present_refused`,
`agent_acl_users_modify_refused`, `agent_acl_users_write_dac_alone_refused`,
`agent_acl_ancestor_users_delete_refused`, `agent_acl_null_dacl_refused`,
`agent_acl_resolver_enforces_for_explicit_agent_profile`, and the ignored live tests
`agent_acl_live_user_created_programdata_dir_refused` and `agent_acl_live_stock_ancestors_accepted`.

**Residuals of the location rule (plan 126.1-25).**

- A UserProfileDir-origin agent block (the `profiles` folder of the nono config directory,
  `user_profile_dir`, `profile/mod.rs:5206`) may come from a directory a previous session could write: the link rules and the
  grant rules apply, but there is no owner or ACL test there, and a directory that a PREVIOUS session
  with a DIFFERENT profile could write, and that this session does not grant, cannot be detected from
  this session's capability set. Operator mitigation: keep agent profiles in a directory no agent
  session is ever granted, or use the locked-down ProgramData location.
- Between the ACL check and the read nothing can write (share mode), but after nono releases the handle
  the file is again protected only by its ACL; the supervisor already holds the parsed result.
- Withdrawn (plan 126.1-35, R3-B-WR-04): the earlier statement that sibling `extends` bases of a locked
  ProgramData profile were covered by that directory's ACL trust was false. The allowed roots also include the user
  profile directory and the pack store, and nothing but the authoring file was read through the checked
  handle. An agent profile has no bases now: `extends` is refused when the file is parsed (below), so
  there is no base to trust or to distrust.
- The ancestor check is a point-in-time read by path; an administrator changing an ancestor ACL after
  the check is out of scope.

The profile also needs an active filtering proxy whose allowlist is non-empty and covers every
`inject_on` service (`network.allow_domain` or a `network_profile`). The TTL cap of 86400 s is a nono
choice (`profile/agent.rs:31`).

### 6.5 Popeye wire format (A1)

POPEYE v0.4.1 section 2.1 leaves the interface to popeye. The adapter in `mod wire`
(`crates/nono-proxy/src/agent_key.rs`) is nono's assumption: POST to the base URL plus the
path constant `MINT_PATH` (`agent_key.rs:225`) with `Authorization: Bearer <user key>` and JSON body
`{agent_id, purpose, ttl_seconds, direct_gateway}`; response JSON
`{key, key_id, expires_at, agent_id, purpose, on_behalf_of, principal_type}` with `expires_at` in
RFC 3339; revoke is DELETE to the base URL plus `REVOKE_PATH_PREFIX` + `key_id`,
authenticated with the same user key, any 2xx counted as revoked. `on_behalf_of` acceptance is a
negative predicate (not an agent shape) and stays `[ASSUMED]` until the popeye owner confirms a
positive user-principal format.

---

## 7. O1 and O3

**O3 (receipt directory and ACL): resolved (D-06).** Directory
`%PROGRAMDATA%\nono\receipts\<sid>\`, where `%PROGRAMDATA%` must equal the OS known-folder
ProgramData root (`validate_and_join_sink_base`, `crates/nono-cli/src/receipt_sink.rs:369-390`).
Files `<sid>.receipt.json`, `<sid>.agent.json`, `<sid>.end.json`. Every object has a PROTECTED DACL
built from scratch: SYSTEM and Administrators full control, the supervisor user read, plus
create/delete-child/traverse on the directory only (6.2), `OW` read on every file and, once sealed, on
the directory. The directory DACL is applied at creation (section 1 step 2). The child gets read only
on `.receipt.json` and `.agent.json` (granted to `ExecConfig.package_sid` and `ExecConfig.session_sid`
when present) and traverse, read-attributes and synchronize on the directory (`DIR_CHILD_TRAVERSE`,
`agent_session_files.rs:69`; `grant_child_read`, `:479`). `.end.json` has no child ACE and is not
child-readable. Writer order is create-new, write through the creating handle, then apply the protected
DACL (spike A4, measured). After the grants the gate seals the directory, verifies it and takes the
record hold (6.2).

Evidence: structural tests `agent_files_acl_*` (unit and e2e), including
`agent_files_acl_e2e_perturbation_granting_write_is_flagged` and `agent_files_acl_record_hold_blocks_delete`;
and the live test `agent_files_acl_live` (`agent_e2e_tests.rs`, ignored by default, refuses an elevated
shell). The live test spawns a real `cmd.exe` and `icacls.exe` through `execute_direct` ->
`spawn_windows_child` -> `resolve_spawn_arm` with the production token arm. It reads both files, then
tries to append to both, create a file in the session directory, `icacls /grant` on both files and the
directory, rename `.agent.json`, delete both files, and create `<sid>.end.json`; each attack is mirrored
on a control object whose DACL gives the session SID full control, and every control succeeds, so the
probe is not blind. Verdicts come from the child's report and from the disk (SHA-256, `icacls` before
and after, the SDDL ACE set, the allowlist checker). It passed from a non-elevated shell on 2026-10-23
(plan 126.1-21 final run): `token_arm=Some(WriteRestricted) revoked=true write_dac_denied=true
delete_denied=true rename_denied=true end_create_denied=true`, `bytes_unchanged=true sddl_unchanged=true
acl_listing_unchanged=true allowlist_check=Ok(())`. Plan 126.1-29 added `agent_files_acl_live_grandchild`: a real child starts a delete-looping `cmd`
grandchild and exits; after the run the records are byte-identical to the child's snapshots, no delete
succeeded, the heartbeat file stopped growing and the last chained record is `Ran`
(`token_arm=Some(WriteRestricted) heartbeats=10 grandchild_delete_denied=true records_intact=true
last_chain_outcome=Ran`, non-elevated). Since plan 126.1-42 the same probe also reports `main_exit_marker=true` and
`heartbeats_after_main_exit>=1` (the grandchild outlived the main child; section 1), and the script requires both. The operator run for REQ-END-25 is
`scripts/uat-126.1-req-end-25.ps1` (it fails unless the four denial fields and the grandchild fields are `true`), recorded in
`.planning/phases/126.1-agent-key-session-contract/126.1-UAT.md`.

**O1 (AppContainer `token_arm` on `EntryPath::DirectCli`): documented, not changed (D-15), and now
refused for agent sessions.** The `TokenArm` enum is unchanged (pinned by
`token_arm_variants_are_pinned_d15`, `crates/nono-cli/src/exec_strategy_windows/layer_registry.rs`).
`select_windows_token_arm` (`launch.rs`) has no AppContainer arm. For `nono run`:

- a non-PTY launch yields `WriteRestricted`, which is what the live test measured and the only arm an
  agent session may use;
- a profile with `windows_low_il_broker: true` yields `BrokerLaunchNoPty`, which Liam rejects and
  `resolve_spawn_arm` refuses for an agent session before any process exists;
- a launch that allocates a PTY yields `BrokerLaunch`, refused the same way;
- `--detached` would yield `Null`, but agent sessions refuse every detached shape (section 1).

Liam measures the value an AppContainer DirectCli launch reports and records it; any new variant is a
later receipt-shape change, and an arm is added to `AGENT_SESSION_MEASURED_ARMS` only with a live
measurement.

---

## 8. Open items and gaps

| Item | Status |
|---|---|
| Upstream injection end to end | The agent key arriving at the service as `Authorization` is proven at proxy-crate level only (`session_route_injects_agent_key_on_hometown`, hermetic TLS upstream). It is not exercised end to end from the CLI: production routes verify `https://<fqdn>` against webpki roots and the CLI path has no loopback/CA seam. |
| Live run against a real popeye | Not done in this phase. Popeye exists as specs only, and the release binary cannot trust the test stub's certificate. This is Liam gate 1, owned by Liam. |
| Measured arm | Only `WriteRestricted` is measured (`agent_files_acl_live`, `agent_user_key_keyring_live`). The AppContainer and `BrokerLaunchNoPty` arms are unmeasured and refused for agent sessions (`AGENT_SESSION_MEASURED_ARMS`). |
| AppContainer ancestor traverse (A3) | Unmeasured. `C:\ProgramData` carries no ALL APPLICATION PACKAGES ACE on this host (static SDDL, `126.1-SPIKE-ACL.md`), so an AppContainer child likely needs a one-time admin traverse grant on the ancestors to read the records. Moot while AppContainer is refused. |
| Console Ctrl-handler revoke | Never fired by a real console event. It is covered by unit tests that call the handler body (`ctrl_event_body`) over a private slot: `agent_end_record_handler_path_uses_registered_ctx`, `agent_hold_job_console_path_quiet`, `agent_hold_job_close_event_bounds`, `agent_hold_job_close_event_drain_uses_close_bound`. Bounds and residuals (the `run_lock` wait outside the close-event budget, the unbounded console refusal emitter, an abandoned revoke worker recorded as `key_revoked: false`) are in section 1. |
| Bad `key_id` refusal | Unit level only (`agent_refusal_key_id_uppercase`, `agent_refusal_key_id_short`); the stub cannot script it end to end. |
| Supervisor hard kill | Leaves TTL expiry as the only revoke; no `.end.json`. It also drops the record hold, so only the job-object kill of the child remains between a still-running child and a delete or rename of its records (6.2); every handle closes with the supervisor, so kill-on-close does fire. The receipt sink's DENY ACE for the session SID is not revoked and stays on the sink, naming a SID that no longer exists. The job-drain rule (section 1) covers every path that runs code; a hard kill runs none. |
| Record hold and sink DENY ACE leaked after a drain timeout | If the job has not emptied after 5 s the record hold AND the receipt sink's session DENY ACE stay in place until the supervisor exits (both are `mem::forget`-leaked), and the revoke context keeps a duplicate job handle (section 1). The next session is unaffected (new session directory, new SID). |
| Panic revoke is best effort | The hook does not wait on a lock and takes no tracing writer lock on any thread it involves; its only waits are the job drain, bounded at 2 s, and the revoke worker, bounded at the 4 s revoke timeout plus 0.5 s (6.5 s in all, even with a stuck worker; an abandoned worker is recorded as `key_revoked: false`). A double panic, a stack overflow, a direct abort, or a panic while the registration slot or revoke serializer is held leaves only TTL expiry. A panic before any receipt exists leaves `.end.json` but no chained `Refused` record (the hook skips the post-mint emitter). The console handler, unlike the hook, waits on the revoke serializer (at most the 4 s revoke timeout, which can exceed a close event's 5 s OS deadline). Section 1. |
| Chain write failure on a refusal path | If no `Ran` record exists, no receipt of any kind is written (no projection, no chained record), only `.end.json` if that succeeds. If the corrective post-spawn `Refused` chain write fails after the gate chained `Ran` (plan 126.1-41), no `.receipt.json` and no `.agent.json` remain, the chain's last record stays the false `Ran` record, and the guard's fallback chains a `Refused` record with the real `pid` (null handles, every live row `Unconfirmed`) only if the sink works again at finish; a sink that stays down leaves the `Ran` record last (section 1, section 4). |
| Forward-HTTP audit paths | The structured audit event store still records the inbound request path (phantom-redacted, query redacted) for forward HTTP to non-injected hosts (`log_l7_request`) and for non-session routes. Session audit events are path-free only for agent session routes (A-WR-07). |
| Request head bounds (replaces "Unbounded request line", plan 126.1-31; truncated heads, plan 126.1-39) | Fixed: every head line is read through a byte cap (request line 8 KiB then 414; header block 64 KiB or one LF-less line then 431; non-UTF-8 bytes then 400), the request line passes one strict parser on every path, and a head that ends before the blank line is refused with 400 (section 3 (e)). No head-related residual remains except the unzeroized `BufReader` buffer (T-126.1-173, below). |
| Forward path: Upgrade/WebSocket removed (plan 126.1-33) | Forward HTTP strips hop-by-hop headers (including `Upgrade`) and sends `Connection: close`, so an upgraded protocol over the forward path no longer works; an origin silent for 30 s, a relay longer than 300 s, or an upstream that does not read the request within that deadline (plan 126.1-37) is cut (section 3). |
| User-key value check is a whole-value compare (plan 126.1-28) | A child variable embedding the key in a larger string, and an OAuth2 client secret, SPIFFE or AWS credential equal to the user key at the proxy, are not caught by the digest; they are covered only by the reference walk (section 2). |
| Credential copies that remain (plans 126.1-32, -39, -40; T-126.1-144, T-126.1-173) | The six residual copies of section 3 (e): `KeyMaterial::duplicate_for_route` (exact-size zeroizing, one per route); `parse_mint` (serde_json's scratch buffer on a key with JSON escapes, hyper's un-zeroized response `Bytes`); copies inside the `url` crate, hyper's `HeaderValue` and I/O buffers and tokio-rustls record buffers; the proxy session token in plain `String`s (the child's own credential); the fact that a scanner cannot prove absence of copies (capacity tests are primary); `urlencoding::decode_binary`'s own `Vec`. Plus the tokio `BufReader` internal buffer, which can hold `Proxy-Authorization` bytes and cannot be zeroized (no mutable access; same class as T-126.1-144). |
| Location rule: user-profile-directory origin (plan 126.1-25) | No owner or ACL test; an agent block there may come from a directory a previous session could write (6.4). |
| SNI fronting inside a blind CONNECT tunnel (A-WR-01 (d)) | Accepted residual, section 6.1; mitigation is exact allowlist entries, no wildcards over the service zone, no IP literals. |
| `on_behalf_of` rule is a negative predicate | `[ASSUMED]` until popeye confirms a positive user-principal format (A1). |
| Per-user secret stores other than Credential Manager | Unmeasured. The `WriteRestricted` child can read Credential Manager (plan 126.1-21), so it does not isolate the per-user credential API; DPAPI-protected data and similar were not tested. |
| AppContainer and `BrokerLaunchNoPty` arms | Unmeasured for agent sessions and refused (`AGENT_SESSION_MEASURED_ARMS`); the plan 126.1-29 grandchild probe and the plan 126.1-21 credential probe measured `WriteRestricted` only. |
| Launch latency from DACL propagation (deferred item 1, plan 21) | Granting the package SID read-attributes on a user-owned ancestor of the program (`AppliedAncestorReadAttributesGuard`, plan 77-01) can re-propagate inheritance over a large user-owned tree: a program under a big build tree took more than 10 minutes to spawn on the dev host, and a temp-dir program about 137 s. A launch-latency defect for confined programs in large user-owned trees, not specific to agent sessions; see `deferred-items.md`. |
| Leaked dead-SID ACEs (deferred item 2) | `C:\Users\OMack\nono`, `target`, `target\debug` and `target\debug\deps` carry ACEs for per-run package SIDs that no longer exist (killed test runs skip the guard's revert). They grant rights only to dead SIDs and were not cleaned up. |
| `env://` variable name in a debug log (deferred item 3) | `nono::keystore::load_from_env` logs the variable name at debug level on a successful load, so `-vv` shows it. The agent session module's own errors and logs are scheme-only, and the user-key refusals of section 2 never print the variable name. |
| Built-in profiles with an agent block | `policy.rs` now forwards the agent block of an embedded built-in profile and the origin rule refuses it (6.4). No shipped built-in carries one. |
| `pid = 0` invariant | Test-only check; no runtime guard in `emit_enforcement_receipt`. |
| Remediation code for mint refusals | `ClearStaleLayerResidue` (WR-14); not specific to agent-key refusals. |
| Test-only feature in release builds | CI and every release build assert that `nono-sandbox-proxy`'s `test-support` feature is absent from the dependency graph of `nono-sandbox-cli` for every target (`--target all` and `x86_64-pc-windows-msvc`) and for the default and every non-test feature set (`cargo tree -p nono-sandbox-cli -e normal,build,features -i nono-sandbox-proxy`), by running one script, `scripts/check-release-graph.sh`, from the step "Assert release graph excludes proxy test-support" in `ci.yml` and from the `release-graph-guard` job that `build` needs in `release.yml` (section 3). Validated locally only; not yet run on CI runners. |
| Broker-spawn reachability for a WriteRestricted child (plan 126.1-42, T-126.1-184 accepted) | Unmeasured: whether a `WriteRestricted` child can ask a broker service (COM activation, WMI, Task Scheduler) to start a process. A process started that way is created by the service, not by the child, so it is not a member of the job: the job drain neither waits for it nor ends it, and the record hold can be released while it is alive. Its token, and therefore its access to the record files (6.2 argues from the child's restricted token), were not measured. Needs a live probe before the claim "the records are protected from everything the child can start" can be made. |
| Reverse-route bound sizing (plan 126.1-38, T-126.1-168 accepted) | Upstream idle 300 s and overall exchange 3600 s (and, on a session route, the agent key's remaining TTL, with whole-second granularity) were chosen for LLM and SSE streams and were not measured against the real services. A stream that pauses longer than 300 s or runs longer than an hour is cut, with the status seen so far audited (section 3). |
| Revoke-context job-handle duplicate (plan 126.1-41, R3-B-IN-02) | Kept deliberately for the life of the revoke context: the console handler and panic hook read it lock-free. As a consequence closing the containment's handle is not the last close of the job object and `KILL_ON_JOB_CLOSE` is a backstop only for hard kills and non-agent sessions; the explicit terminate is the guarantee (section 1). |
| Supervisor-side user-key digest compare is not constant time (plan 126.1-40) | `UserKeyDigest::matches` (`agent_session.rs:317`) compares two `[u8; 32]` with `==`; only the proxy-side compare is constant time. The compared value is launch-supplied and no child exists while it runs (section 2). |
| Proxy cancellation latency (plan 126.1-37) | Shutdown cancels a connection task at the next poll of its future; a task blocked in a non-async call would not be preempted. None is known on these paths (section 3). |
| Template-rule side effects (plan 126.1-36) | A literal `%NAME%` anywhere in an agent profile is refused; the capability banner of a non-agent profile still shows the expanded path of a granted environment-sourced path; CLI-flag paths are not shielded (6.4). |

### Compatibility notes

**`malformed_request` audit category (R2-A-IN-03, deferred with reason).** Phase 126.1 added
`NetworkAuditDenialCategory::MalformedRequest` (`crates/nono/src/undo/types.rs:301`, wire string
`malformed_request` under `rename_all = "snake_case"`), and plan 126.1-31 now records it for oversize
and malformed request heads as well. The enum has no `#[serde(other)]` escape variant, by design: its
own documentation records the Phase 115-02 D-09 decision that no unknown-variant escape exists, and a
tolerant variant would reverse that decision. Consequence: **a reader built against an older `nono`
core cannot decode a phase-126.1 audit trail that contains a `malformed_request` event until it is rebuilt
against a core that has the variant.** Checked 2026-10-24: nono-py encodes the category through the
enum's own serde derive (`../nono-py/src/proxy.rs`, `denial_category_to_string`, Phase 115-05 D-10), so it
needs no code edit, only a rebuild against this core (a dependency bump and a release); `../nono-ts/src/lib.rs`
has no denial-category mirror today, so it is affected only if it re-exports audit events decoded by an
older core. Both live in separate repositories outside this phase's file set. Follow-up recorded in
`deferred-items.md` ("From plan 126.1-34"). Anyone reading a phase-126.1 trail with an older reader should update the reader first.

**Phase 126.1 wire and behaviour changes a consumer can observe:** 414 and 431 responses and the
strict request line (section 3 (e)); `400` for a head that ends before the blank line, and bounded
drains after 400 and 408; only eight client headers forwarded on a session route; headers named in a
client's `Connection` header dropped on every reverse route; forward HTTP `Connection: close`, no
Upgrade, the proxy's own `Host`, and a bounded upstream write; every reverse upstream request carries
`Connection: close` and a reverse or session-route exchange ends after 300 s of upstream silence, 3600
s overall, or the key's TTL on a session route; shutting down or dropping a `ProxyHandle` closes live
connections; `Refused` records with a real `pid` after `CreateProcess`, and no `.receipt.json` after a
failed corrective write; teardown bounds of 6.5 s (panic hook, CTRL_C, CTRL_BREAK) and 4 s (close,
logoff, shutdown); the ancestor-aware ACL remedy text; profile load refusals for a self-contained or
template violation in an agent profile (an agent profile that used `extends`, hooks, packs or
`$NAME` paths stops loading), and, for every profile, environment-sourced path templates printed as
templates in log lines; new launch refusals (section 5).

### [ASSUMED] ledger

| ID | Assumption | Owner who must confirm | State |
|---|---|---|---|
| A1 | Popeye wire format: paths, `Authorization: Bearer <user key>`, JSON field names, RFC 3339 `expires_at`, DELETE revoke (section 6.5); `on_behalf_of` agent-shape refusal | popeye owner | `[ASSUMED]`, isolated in `mod wire` |
| A2 | Injected header on gateway/hometown/olive is `Authorization: Bearer <agent key>` | gateway, hometown and olive service owners | `[ASSUMED]`; header constant `INJECT_HEADER` at `session_route.rs:38` |
| A3 | AppContainer child can traverse `%PROGRAMDATA%\nono\receipts` after grants on the per-session directory; ancestors may need an admin grant | nono owner (measure); Liam (O1 run) | `[ASSUMED]`, unmeasured; moot while AppContainer is refused for agent sessions |
| A4 | Create, write, then apply a protected DACL keeps the creating handle writable and blocks fresh writes | nono owner | Measured (`126.1-SPIKE-ACL.md`) |
| A5 | Every detached shape (`--detached`, internal supervisor, `NONO_DETACHED_LAUNCH`) is refused for agent sessions | nono operator | Implemented in `nono run` and in the foreground preflight; operator confirms |
| A6 | `agent.services.gateway` is required for every agent profile; it is exempt from the allowlist rule **only when it is not in `inject_on`**, and checked like any other service when it is | nono operator, Liam owner (Liam's profile must add it) | Implemented (updated by plan 126.1-17); operator confirms |
| A7 | Directory ACL grants the supervisor create/delete-child for `.end.json`; the child's protection is the `WriteRestricted` arm, `OW` ACEs and the supervisor record hold (6.2) | nono operator | Implemented and live-measured for `WriteRestricted` (plan 126.1-19); operator confirms |
| A8 | `AgentKeyInjection` uses `ConfirmedByEnforcingComponentReport` with its own evidence channel | nono owner | Implemented (`layer_registry.rs`) |
| A9 | After a successful mint, a launch refused later still revokes, writes a `Refused` receipt if none exists, and writes `.end.json`; `.agent.json` absent | nono operator | Implemented (plan 126.1-20); operator confirms |
| A10 | Refuse an `expires_at` in the past or beyond requested TTL + 60 s | popeye owner | Implemented (`agent_session.rs:169`, `:404`) |
| A11 | `--purpose` without an agent profile refuses (stricter than spec); agent profile without `--purpose` refuses (spec) | spec owner | Implemented |
| A12 | `AgentId` has the single variant `liam`; unknown `agent_id` refuses | spec owner | Implemented (`receipt.rs:420-438`) |
| A13 | The allowlist check uses the proxy's own matcher (`HostFilter::try_new_strict` + `check_name`) | nono owner | Implemented; wildcard, spelling, lookalike and apex cases tested (plan 04) |
| A14 | OWNER RIGHTS ACE removes the owner's implicit WRITE_DAC | nono owner | Measured. First read as "therefore not used"; plan 126.1-19 uses the effect deliberately: `OW` on every file at creation and on the directory at the seal, after every grant (6.2) |
| A15 | An agent session may run only on a token arm that has been measured; the allowlist is `AGENT_SESSION_MEASURED_ARMS` = `[WriteRestricted]` | nono owner | Implemented (plan 126.1-18); adding an arm needs a live measurement |
| A16 | `user_key` may come only from `env://`; `keyring://` is excluded because a `WriteRestricted` child can read Credential Manager | nono owner | Measured 2026-10-23 (plan 126.1-21) |
| A17 | An agent block is honoured only from the top level of one local user profile file: the user profile directory, or an explicit file that is an absolute path, not a link, outside the package store and every session write grant, and (Windows) directly inside `C:\ProgramData\nono\profiles` with SYSTEM, Administrators or TrustedInstaller ownership of the file, its directory and every ancestor (`C:\ProgramData\nono` included) and non-admin trustees limited to read/execute (6.4). The file is self-contained: no `extends`, hooks, packs, dynamic tokens or non-built-in environment templates (6.4) | nono operator | Implemented (plans 126.1-21, 126.1-24, 126.1-25, 126.1-35, 126.1-36, 126.1-43); operator confirms and creates the locked-down directories; the user-profile-directory origin has no ACL test (residual in 6.4) |
| - | JSON field names of the `agent` block and the 86400 s TTL cap (section 6.4) | Liam owner (profile), spec owner | `[ASSUMED]` translation |
