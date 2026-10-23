# Agent-Key Session Contract (nono Phase 126.1)

**Status:** Implemented on Windows; live real-popeye run outstanding (Liam gate 1)
**Phase:** 126.1 - Agent-Key Session Contract (NONO v0.4.1 sections 3-4, v0.4.2 sections 2-3, v0.4.3 sections 3-9)
**Date:** 2026-10-23 (corrected after plans 126.1-15 through 126.1-21; the first version was 2026-10-22)
**Audience:** the Liam owner (consumer, gate 1) and the spec owner (NONO v0.4.x)
**Verified against:** branch `milestone/v2.13-carryforward-closeout`, commit `e02fa1c0` (plan 126.1-22 code) and later

Every statement below was checked against the code at the cited `file:line` or against the named
test. Paths are relative to the repo root. `crates/nono-proxy` is the package `nono-sandbox-proxy`,
`crates/nono-cli` is `nono-sandbox-cli` (binary `nono`, no lib target), `crates/nono` is
`nono-sandbox`. Items marked `[ASSUMED An]` are not confirmed by their owner; see section 8.
Plan numbers such as `126.1-19` refer to the SUMMARY files under
`.planning/phases/126.1-agent-key-session-contract/`; each records the measurement or perturbation
proof behind the claim it is cited for.

---

## 1. What nono does per session

Command: `nono run --profile <agent profile> --purpose <purpose> -- <agent command>`
(`--purpose` is on `RunArgs`, `crates/nono-cli/src/cli.rs:2838`). Windows only.

`prepare_agent_launch` (`crates/nono-cli/src/exec_strategy_windows/agent_session.rs:829`) runs these
steps in this order; no child process exists during any of them:

1. **Validate.** The profile `agent` block (`validate_agent_config`, `crates/nono-cli/src/profile/agent.rs:318`)
   and every `inject_on` FQDN, **including `gateway` when it is in `inject_on`**, against the final
   proxy allowlist (`validate_inject_allowlist`, `profile/agent.rs:405`, using the proxy's own
   `HostFilter` matcher). An empty allowlist is refused first (section 5). The agent block is honoured
   only from a local user profile (section 6.4).
2. **Create the per-session directory** `%PROGRAMDATA%\nono\receipts\<sid>\`. The sink directory is
   provisioned first (`provision_then_create`, test `agent_sink_provisioned_before_session_dir`, plan
   126.1-20), so the first session on a fresh host works. The directory is created atomically with a
   protected DACL (`SessionDir::create_in`, `crates/nono-cli/src/agent_session_files.rs:172`, core
   primitive `create_dir_with_protected_dacl`, `crates/nono/src/sandbox/windows.rs`); a pre-existing
   directory or junction is refused, and so is a directory that is not empty right after creation
   (`protected_dacl_create_dir_refuses_existing`).
3. **Mint.** Load the user key from the profile's credential URI into `Zeroizing` memory
   (`load_user_key`, `agent_session.rs:233`; only `env://` is accepted, section 6.4), derive the
   exchange base URL `https://<agent.services.gateway>` or take the HKLM override
   `HKLM\SOFTWARE\Policies\nono\AgentKeyExchangeUrl` (`exchange_base_url`, `agent_session.rs:131`,
   `crates/nono/src/machine_policy.rs:325`), and make exactly one exchange call
   (`AgentKeyClient::mint`, `crates/nono-proxy/src/agent_key.rs:434`: single attempt, no retry, no
   cache, redirects refused, 10 s timeout `agent_key.rs:37`, 64 KiB response cap `agent_key.rs:36`).
   The response is refused unless `principal_type == "agent"`, `agent_id` and `purpose` equal the
   request, and `on_behalf_of` is non-empty, is not the agent id (ASCII case-insensitive), and is not
   `agent` or `agent` followed by any non-alphanumeric byte after trimming and lower-casing
   (`check_response`, `agent_key.rs:176`; tests `agent_key_obo_refuses_agent_shapes`,
   `agent_key_obo_accepts_user_principals`); `key_id` must parse as a lowercase canonical UUID and
   `expires_at` must be RFC 3339, after now and no later than now + TTL + 60 s
   (`validate_minted`, `agent_session.rs:199`, `EXPIRY_SLACK_SECS`, `:74`) [ASSUMED A10]. The mint
   response body, the deserialized key and the Authorization value are held in zeroizing buffers
   (tests `agent_key_zeroize_*`); the `HeaderValue` copy inside hyper cannot be zeroized from this
   crate and is an accepted residual (module doc of `agent_key.rs`). On a refusal after popeye already
   minted a key, nono revokes that key best effort before returning the error. On success the
   console control handler and the panic hook are installed (`install_ctrl_handler`,
   `agent_session.rs:634`).
4. **Arm the revoke guard** with the session directory (`attach_session`, `agent_session.rs:851`). From
   here every early return drops the guard, which revokes, writes a `Refused` receipt if none exists
   yet (section 4), and writes `.end.json`.
5. **Start the proxy** with one injecting reverse route per `inject_on` service
   (`start_proxy_runtime_with_session`, `crates/nono-cli/src/proxy_runtime.rs`;
   `start_with_session_routes`, `crates/nono-proxy/src/session_route.rs:214`). The session proxy
   refuses an empty allowlist and always runs a strict host filter (`session_route.rs:222`; test
   `session_reach_session_proxy_forces_strict`).
6. **Build the child env and context** from the proxy's actual bound port, and record how many
   session routes were actually installed (`ProxyHandle::session_route_count`,
   `crates/nono-proxy/src/server.rs:119`).

**Token arm.** An agent child runs only on the `WriteRestricted` token arm. `resolve_spawn_arm`
(`crates/nono-cli/src/exec_strategy_windows/launch.rs:1733`), the only production caller of
`select_windows_token_arm`, refuses every arm not in `AGENT_SESSION_MEASURED_ARMS`
(`launch.rs:1696`, currently `[WriteRestricted]`, `arm_is_measured_for_agent` has no wildcard arm)
before any token or process exists, so `AppContainer`, `BrokerLaunch`, `BrokerLaunchNoPty` and `Null`
are refused for agent sessions (tests `agent_arm_*`, plan 126.1-18). Only the `WriteRestricted` arm
has been measured (section 6.2, section 7).

**Detached shapes.** `--detached`, the internal supervisor flag and the presence of
`NONO_DETACHED_LAUNCH` (any value) are all refused for an agent session, in `nono run` at both
resolution sites (`resolve_run_agent_launch`, `profile/agent.rs:213`) and in the foreground
before `run_detached_launch` spawns anything (`detach_preflight`,
`crates/nono-cli/src/app_runtime.rs:276`; tests `agent_detached_*`, plan 126.1-18). A profile that
cannot be resolved counts as an agent profile for that check (`profile_agent_status`, fail closed).

Then the child is created suspended. Before `ResumeThread`, the attestation gate writes the chained
receipt record, `<sid>.receipt.json`, `<sid>.agent.json`, grants the child read on those two files,
seals the record set, runs the structural DACL check and takes the supervisor's record hold
(`write_agent_projections`, `launch.rs:2501`, order: grants, receipt, agent, `seal`,
`verify_record_dacls`, `hold_records`). Any failure there appends a corrective `Refused` chain record,
deletes `.agent.json`, rewrites `.receipt.json` as `Refused` (`reconcile_agent_projections`,
`launch.rs:2558`), and the suspended child is terminated. For an agent session a failed chain write
is itself a refusal, whatever `RequireReceipts` says (section 4).

**Revoke.** `finish_agent_session` runs after `execute_direct` and after `execute_supervised_runtime`
return, before the after-hook and `std::process::exit` (`crates/nono-cli/src/execution_runtime.rs:39`,
`:754`, `:856`; source-scan gate `agent_wiring_every_exit_site_follows_a_finish_call`). The revoke runs
at most once across `finish`, `Drop`, the console handler and the panic hook (`run_revoke_once`,
`agent_session.rs:390`), with a 4 s timeout (`agent_key.rs:38`), and writes `<sid>.end.json` with
`key_revoked` true or false (`write_end_record`, `agent_session.rs:450`). The console handler covers
`CTRL_C/BREAK/CLOSE/LOGOFF/SHUTDOWN` and returns FALSE so default termination still happens
(`ctrl_handler`, `agent_session.rs:589`).

**Panic revoke is best effort (B-WR-07, plan 126.1-20).** `install_panic_hook`
(`agent_session.rs:623`, its own `std::sync::Once`) chains a hook that calls `panic_revoke`
(`agent_session.rs:607`). That function uses `try_lock` on the registration slot and on the revoke lock
and returns at once if either is held; it then runs the same at-most-once body. It covers a panic in
any thread, including the proxy runtime threads (test `agent_panic_hook_revokes_registered_session`).

**Not guaranteed.**

- A hard kill of the supervisor (TerminateProcess, crash without unwinding, power loss) runs none of
  the four triggers. The agent key then stays valid until its TTL expires; no `.end.json` is written.
- The panic hook leaves only TTL expiry when: a double panic occurs, the stack overflows (no hook
  runs), the process aborts directly (`process::abort`), or the panic happens while the registration
  slot or the revoke lock is held (for example inside the revoke itself), because the hook never blocks.
- The console-handler path has not been fired by a real console event; it is covered by the unit test
  `agent_end_record_handler_path_uses_registered_ctx`, which calls the handler body over a private slot.

---

## 2. Child environment

The child receives these variables (env block built by `build_child_env_from`,
`launch.rs:778`; pinned end to end by `agent_record_e2e_child_env_keeps_proxy_vars_and_loopback_no_proxy`,
`crates/nono-cli/src/exec_strategy_windows/agent_e2e_tests.rs`):

| Variable | Value | Source |
|---|---|---|
| `NONO_RECEIPT_PATH` | `C:\ProgramData\nono\receipts\<sid>\<sid>.receipt.json`, plain drive form, absolute | `agent_session_files.rs:92` (`env_pairs`), `child_visible_path` (`agent_session.rs`) |
| `NONO_AGENT_RECORD_PATH` | `C:\ProgramData\nono\receipts\<sid>\<sid>.agent.json`, plain drive form, absolute | same |
| `NONO_SERVICE_<NAME>_URL` | `http://127.0.0.1:<port>/svc/<service_id>`, one per `inject_on` entry | `session_route.rs:83` |
| `NONO_PROXY_TOKEN` | the per-run proxy session token (64 hex chars) | `crates/nono-proxy/src/server.rs:208`; `test_proxy_env_vars` |
| `HTTP_PROXY`, `HTTPS_PROXY`, `http_proxy`, `https_proxy` | `http://nono:<session token>@127.0.0.1:<port>` | `server.rs:175`, `:204-213` |
| `NO_PROXY`, `no_proxy` | `localhost,127.0.0.1` plus any bypass hosts | `server.rs:177-201` |
| `NONO_NO_PROXY` | canonical form of the same bypass list | `server.rs:207` |
| `NODE_USE_ENV_PROXY` | `1` | `server.rs:222` |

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
which is also the path the route is registered under (`route_key`, `session_route.rs:50-52`). There is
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
(`session_route.rs:35`, `:55-75`) and forwards to `https://<service FQDN><upstream path>` on port 443,
verified against the system/webpki roots with exact hostname matching (D-03;
`session_route_upstream_hostname_mismatch_is_refused`). Proven at proxy-crate level by
`session_route_injects_agent_key_on_hometown` and `session_route_olive_carries_the_same_session_key`.
Responses observed by tests:

- wrong or missing session token: 401, nothing forwarded (`session_route_wrong_session_token_is_refused_and_not_forwarded`);
- key past `expires_at`: 401 with an empty body, nothing forwarded, never re-minted. The deadline is
  checked at lookup and again immediately before the credential is injected, so a request that was
  slow to arrive cannot carry an expired key (`deny_session_expired`, `reverse.rs:123`;
  `agent_key_injection_e2e_expired_key_is_401_and_never_reminted`,
  `session_route_expiry_recheck_at_injection`, plan 126.1-16);
- `/svc/<service>` for a service not in `inject_on`: the connection is closed with no response and
  nothing is forwarded (`agent_record_e2e_service_not_in_inject_on_has_no_env_var_and_no_route`);
- a malformed request (section 3 (e)): `400`, or `408` when the request line, header block or body is
  not received in time.

`127.0.0.1` is in `NO_PROXY`, so an HTTP client that honours `NO_PROXY` connects to the route directly
rather than through `HTTP_PROXY`.

**Variables removed from the inherited environment** of an agent session's child, matched ASCII
case-insensitively (`is_agent_scrubbed_env_name`, `launch.rs:745`): `NONO_RECEIPT_PATH`,
`NONO_AGENT_RECORD_PATH`, every name starting with `NONO_SERVICE_`, and the variable named by an
`env://NAME` user-key URI (`denied_env_for`, `agent_session.rs:147`). nono's own values are appended
afterwards. Tests: `agent_record_e2e_spoofed_contract_variables_do_not_reach_the_child`,
`agent_env_scrub_removes_spoofed_contract_variables`, `agent_sentinel_full_run_neither_key_in_log_files_env_or_argv`.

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
`http://nono:<session token>@127.0.0.1:<proxy port>` (`server.rs:175`). The lowercase `http_proxy` /
`https_proxy` and `NODE_USE_ENV_PROXY=1` are also set (`server.rs:211-222`). The agent session path
reuses the ordinary proxy start, which copies `handle.env_vars()` into the child env
(`proxy_runtime.rs`) and then appends the `NONO_SERVICE_*` variables. Tests:
`agent_record_e2e_child_env_keeps_proxy_vars_and_loopback_no_proxy` (perturbation-checked: removing
the loopback seed in `server.rs` made it fail), `test_proxy_env_vars` (`server.rs`).

**(b) `NO_PROXY` is NOT empty.** It is seeded with `localhost,127.0.0.1` (`server.rs:186-187`), then
any bypass hosts are appended (`server.rs:194-196`). The seed is cleared only when
`managed_loopback_upstream` is true (`server.rs:190-193`), and `start` always sets it false in this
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
   proven not to be an injected service" (`session_gate_denial`, `server.rs:930`). `NotInjected` hosts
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
3. **Allowlist.** The session proxy refuses an empty allowlist and forces a strict host filter, so it
   can never run as allow-all (`session_route.rs:222`; `session_reach_session_proxy_forces_strict`).
   The CLI refuses the same condition earlier (section 5).

A `gateway` FQDN that is in `agent.services` but not in `inject_on` is not refused by these rules: it
is only the exchange endpoint, contacted by the supervisor's own client.

**(d) No `NONO_SERVICE_*` variable exists for a service outside `inject_on`, and inherited
`NONO_SERVICE_*` variables are scrubbed.** `session_service_env_vars` emits exactly one pair per
`inject_on` service (`session_route.rs:83`); `ProxyHandle::env_vars` emits none and no `*_BASE_URL`
for session routes (`session_route_handle_env_has_only_d04_vars_no_base_url`). Inherited names with
the `NONO_SERVICE_` prefix are dropped case-insensitively (`launch.rs:745`). Tests:
`agent_record_e2e_service_not_in_inject_on_has_no_env_var_and_no_route`,
`agent_record_e2e_spoofed_contract_variables_do_not_reach_the_child`,
`agent_env_scrub_removes_spoofed_contract_variables` and `..._case_insensitively_by_prefix_class`.

**(e) Request framing and deadlines (plans 126.1-15 and 126.1-16).** The proxy parses the client's
header block once, before method dispatch, with a strict RFC 9112 parser
(`parse_request_headers`, `crates/nono-proxy/src/http_headers.rs:217`). Refused with
`400 Bad Request` (empty body, `Connection: close`; `server.rs:1672`): non-UTF-8 or NUL bytes,
obs-fold, a line without a colon, an empty or non-token name, whitespace before the colon, any control
byte including a bare CR, a duplicate `Host`, `Content-Length`, `Authorization` or
`Proxy-Authorization` (identical values included), a non-digit or overflowing `Content-Length`, any
`Transfer-Encoding`, and data after the terminating empty line. Forward HTTP additionally requires the
`Host` header to equal the absolute-URI authority, else `400` and nothing is connected
(`forward_host_matches_authority`, `server.rs:1122`, refusal `server.rs:1359`). The reason goes to the
audit trail (`MalformedRequest`) and the log; it never contains a header value. Tests:
`header_strict_*` (17), `header_strict_matrix_every_entry_path`.

Deadlines: the request line and header block must arrive within the header-read timeout, and every
request body read has a deadline (`REQUEST_READ_TIMEOUT`, 30 s, `reverse.rs:51`; on a session route the
body deadline is capped at the key's remaining TTL). On expiry the proxy sends `408 Request Timeout`
with `Connection: close` (`REQUEST_TIMEOUT_RESPONSE`, `server.rs:1548`). Tests:
`header_read_deadline_idle_connection`, `session_route_expiry_read_deadline_caps_ttl`,
`body_read_helper_used_everywhere`, `proxy_state_dropped_after_idle_connection_deadline`.
**Residual (plan 126.1-16, not fixed):** `read_request_head` reads the request line with an unbounded
`read_line` (`server.rs:1570`). Only the header block has a size cap (`MAX_HEADER_SIZE`). The time is
bounded by the deadline above; the memory used for the request line is not.

**Network egress outside the proxy.** With an active proxy, nono sets the capability network mode to
`ProxyOnly { port }` (`proxy_runtime.rs`). On Windows that mode is enforced by the existing WFP
backend selection (`crates/nono-cli/src/exec_strategy_windows/network.rs:1642-1645`). That enforcement
is not part of this phase and no phase 126.1 test exercises it.

---

## 4. Receipt and records

**Enforcement receipt.** `schema_version = 2` (`RECEIPT_SCHEMA_VERSION`, `crates/nono/src/receipt.rs:252`)
with 14 census rows; `LayerId::AgentKeyInjection` is the 14th (`receipt.rs:131`). The row is
`Confirmed` for a launched agent session only when the proxy has a bound port and every `inject_on`
route was actually installed (`agent_key_confirmed_from`, `launch.rs:2016`; tests
`agent_census_confirmed_needs_enforcing_facts`, `agent_key_injection_e2e_confirmed_schema2_with_14_rows`).
It is `Unconfirmed` for a refused mint, for a session refused after the mint, and for any pre-gate
refusal of an agent session (`census_for_pre_gate_refusal`, `launch.rs:2712`,
`agent_census_pre_gate_rows_never_not_applicable`): an agent refusal receipt never reports the session
as non-agent. It is `NotApplicable` only for a non-agent session
(`agent_key_injection_e2e_non_agent_session_is_not_applicable`).

**`pid = 0` (D-07).** `pid = 0` means the session never spawned. It occurs only on a `Refused` receipt
(`receipt.rs:289-293`; producers `build_unspawned_refusal_receipt` and
`build_unspawned_refusal_receipt_after_mint`, `launch.rs:2836`, `:2850`). The invariant is enforced by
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
| Refused at or after the gate (a gate layer, projection write/grant/verify failure, job assignment, resource limit, missing record hold, resume failure) | yes, rewritten as `Refused` | no (deleted if written) | yes | yes, a corrective `Refused` after the `Ran` record |
| Launched and ran | yes, `Ran` | yes | yes, after the child exits | yes, `Ran` |
| Supervisor hard-killed while running | yes | yes | no | yes |
| Chain write itself failed on a refusal path | no | no | yes, if that write succeeds | no |

The "refused after mint, before the gate" receipt is written by the revoke guard when the session
directory has no `.receipt.json` yet (`refusal_emitter`, `run_revoke_once`; tests
`agent_end_record_guard_emits_refusal_only_without_receipt`,
`agent_end_record_e2e_session_abandoned_before_the_gate_still_revokes` [A9],
`agent_refusal_e2e_proxy_start_failure_records_refused`, `agent_end_record_no_double_receipt_after_gate`).
Pre-gate emitters that run after the live probe (job assignment, resource limit, missing hold, resume
failure) keep their probed census instead. The "chain write failed" row is the last row of the table:
the unspawned writers write the projection only after the chain record succeeded
(`write_unspawned_receipt`, `launch.rs:2952`), so on that path no `.receipt.json` exists, only the
degrade log line and, if it can be written, `.end.json`.

**A chain-write failure refuses every agent session (B-CR-02, plan 126.1-20).** For an agent session
the gate treats the receipt as required whatever `RequireReceipts` is set to, and
`emit_enforcement_receipt_bytes` (`launch.rs:2410`) returns bytes only when the chain write succeeded.
The launch is refused with the `EnforcementReceiptEmitter` layer, and no `.receipt.json` or
`.agent.json` is written. Tests: `agent_receipt_fail_chain_write_refuses_agent`,
`agent_receipt_fail_non_agent_posture_unchanged`.

Sources: `prepare_agent_launch` (`agent_session.rs:829`), `emit_unspawned_refusal_receipt_in`
(`launch.rs:2903`), `emit_unspawned_refusal_receipt_after_mint` (`launch.rs:2921`),
`reconcile_agent_projections` (`launch.rs:2558`), tests `agent_refusal_e2e_http_500` and the eight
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
(`log_l7_request`, `audit.rs:280`, called from `server.rs:1519`) records the inbound path, with the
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
`profile/agent.rs:283`). No message embeds a run of spaces: they are single-spaced text, so a
substring match on any phrase quoted below works (plan 126.1-22; tests `agent_msg_*`).

| Condition | Message | Source |
|---|---|---|
| Agent profile or `--purpose` on Linux/macOS (D-13) | `agent sessions are Windows-only in this release` | `profile/agent.rs:178` |
| `--purpose` with a profile that has no agent block (A11) | `agent profile: --purpose requires an agent profile (the selected profile has no agent block)` | `profile/agent.rs:251` |
| Agent profile without `--purpose` | `agent profile: an agent profile requires --purpose <PURPOSE> (valid purposes: servicing, origination, collections, analytics, marketing, compliance-review, internal-support)` | `profile/agent.rs:254` |
| Agent profile with `--detached`, the internal supervisor flag, or `NONO_DETACHED_LAUNCH` set (A5), in `nono run` | `agent profile: agent sessions cannot run as a detached supervisor (--detached or NONO_DETACHED_LAUNCH); the session key lifetime is bound to the foreground supervisor` | `agent_detached_refusal`, `profile/agent.rs:276` |
| Foreground `nono run --detached` with `--purpose`, or with a profile that is (or cannot be proven not to be) an agent profile: refused before anything is spawned | the same message | `detach_preflight`, `app_runtime.rs:276` |
| Unknown purpose, wrong case, surrounding whitespace | `agent profile: unknown --purpose (valid purposes: ...)` | `profile/agent.rs:264` |
| Agent profile loaded by any command other than `nono run` (`shell`, `wrap`, `learn`, `proxy`) | ``profile '<name>' declares an agent block; agent sessions are only supported by `nono run` (fail-secure: not started)`` | `check_agent_block`, `profile/mod.rs:3201` |
| Agent block in a profile that is not a local user profile: pack store, registry pack or built-in policy (B-WR-10) | ``profile '<name>' declares an agent block but was resolved from <the pack store / a registry pack / the built-in policy>; agent blocks are honoured only from a local user profile (the user profile directory or an explicit file path), because the agent block chooses where the user key is sent (fail-secure: not started)`` | `check_agent_block`, `ProfileOrigin::may_carry_agent` `profile/mod.rs:3177` |
| `nono agent launch` with an agent profile, client side (D-14) | ``nono agent launch: profile '<name>' declares an agent block; agent sessions are only supported by `nono run` (D-14) (fail-secure: no request was sent)`` | `refuse_agent_profile`, `agent_cli.rs:641` |
| `nono agent launch --profile <name>` where the profile cannot be resolved (a typo, a missing file, an uninstalled registry pack): still refused, but not called an agent profile | ``Sandbox initialization failed: nono agent launch: profile '<name>' could not be resolved (<error>); it cannot be shown to declare no agent block (fail-secure: no request was sent)`` | `refuse_agent_profile`, `agent_cli.rs:641`; test `agent_msg_unresolved_profile_is_not_called_an_agent_profile` |
| Same agent-profile refusal, daemon side | ``error: profile '<name>' declares an agent block; agent sessions are only supported by `nono run` (D-14) (fail-secure: agent not launched)`` | `agent_daemon/control_loop.rs:58` |
| No active network proxy for the agent session | `Configuration parse error: agent sessions require an active network proxy with an allowlist covering the injected services` | `proxy_runtime.rs:708` |
| Empty network allowlist (strict filter required), CLI | `agent profile: agent sessions require a non-empty network allowlist; refusing to inject a key` | `validate_inject_allowlist`, `profile/agent.rs:408` |
| Empty network allowlist, proxy side | `Sandbox initialization failed: Failed to start proxy: Configuration error: agent sessions require a non-empty network allowlist` | `session_route.rs:222`, `proxy_runtime.rs:748` |
| A profile route (or other non-session route) targets an injected service host, in any spelling or by a covering wildcard | `Sandbox initialization failed: Failed to start proxy: Configuration error: route '<prefix>' targets a session-injected service host` | `merge_session_routes`, `route.rs:361` |
| Unknown `agent_id` (only `liam` is known, A12) | `agent profile: agent.agent_id is not a known agent` | `profile/agent.rs:320` |
| `purpose_source` other than `launch_arg` | `agent profile: agent.purpose_source must be "launch_arg" (no other source is supported)` | `profile/agent.rs:323` |
| `key_ttl_seconds` 0 or above 86400 | `agent profile: agent.key_ttl_seconds must be between 1 and 86400` | `profile/agent.rs:329` |
| `user_key` empty, malformed, not an `env://NAME` URI, or any other scheme, including a pasted key and `keyring://`; the value is never shown | `agent profile: agent.user_key must be a credential URI using one of: env:// (the value is not shown)` | `user_key_refusal`, `profile/agent.rs:56`, `validate_user_key` `:75`; test `agent_user_key_scheme_allowlist` |
| Empty `inject_on` | `agent profile: agent.inject_on must name at least one service` | `profile/agent.rs:337` |
| `inject_on` or `services` key outside gateway/hometown/olive | `agent profile: agent.inject_on contains a service outside {gateway, hometown, olive}` / `agent profile: agent.services contains a key outside {gateway, hometown, olive}` | `profile/agent.rs:343`, `:353` |
| Services value is a wildcard, IP literal or not a plain domain | `agent profile: agent.services.<svc> must be a concrete domain, not a wildcard` / `... must be a plain domain name, not an IP literal` / `... is not a plain domain name (<class>)` | `profile/agent.rs:291-302` |
| No `agent.services.gateway` (A6) | `agent profile: agent.services.gateway is required (the exchange endpoint is derived from it)` | `profile/agent.rs:361` |
| `inject_on` service with no `services` entry | `agent profile: agent.inject_on names '<svc>' but agent.services has no entry for it` | `profile/agent.rs:366` |
| Injected FQDN not on the network allowlist, **including `gateway` when it is in `inject_on`** (B-IN-03) | `agent profile: agent.services.<svc> (<fqdn>) is not on the network allowlist; refusing to inject a key` | `validate_inject_allowlist`, `profile/agent.rs:425`; tests `agent_profile_allowlist_gateway_in_inject_on_checked`, `agent_profile_allowlist_gateway_not_in_inject_on_unchecked` |
| Malformed HKLM `AgentKeyExchangeUrl` | `Machine policy load failed: AgentKeyExchangeUrl must be https://<host>[...]` (or the other `validate_agent_key_exchange_url` reasons) | `machine_policy.rs:364-367` |
| User key cannot be loaded from its `env://` source (variable unset, empty, refused name): scheme only, the keystore text and the variable name are dropped; popeye is never contacted | `Startup self-attestation failed for layer AgentKeyInjection: agent profile: agent.user_key could not be loaded from its env:// source` | `load_user_key`, `agent_session.rs:233`; tests `agent_refusal_user_key_message_is_scheme_only`, `agent_refusal_missing_user_key_never_contacts_popeye` |
| `user_key` URI outside the allowed schemes reaching the mint step | `Startup self-attestation failed for layer AgentKeyInjection: agent profile: agent.user_key does not use an allowed credential scheme (the value is not shown)` | `load_user_key`, `agent_session.rs:235` |
| Popeye transport failure, timeout, non-2xx, redirect, malformed body, non-agent principal, different `agent_id`, different `purpose`, invalid `on_behalf_of` | `Startup self-attestation failed for layer AgentKeyInjection: agent key mint refused: <popeye transport error: ...| popeye request timed out | popeye returned HTTP <n> | popeye redirect refused | popeye response malformed | popeye returned a non-agent principal | popeye returned a different agent_id | popeye returned a different purpose | popeye on_behalf_of invalid>` | `agent_session.rs:83` (`mint_failed`), `agent_key.rs` (`AgentKeyError`) |
| Bad `key_id`, bad or out-of-range `expires_at` | `Startup self-attestation failed for layer AgentKeyInjection: popeye key_id is not a canonical lowercase UUID` / `popeye expires_at is not an RFC 3339 timestamp` / `... is before the unix epoch` / `... is not in the future` / `... is beyond the requested lifetime (+60 s)` | `validate_minted`, `agent_session.rs:199` |
| Unmeasured token arm selected for an agent session (B-CR-01) | `Startup self-attestation failed for layer AgentKeyInjection: agent sessions run only on a measured token arm (WriteRestricted); this launch selected <arm>` | `agent_arm_refusal`, `launch.rs:1716` |
| Gate: projections cannot be written, granted, sealed, held or verified; session id mismatch; chain write failed | `LayerAttestationFailed` for the agent session files, or for `EnforcementReceiptEmitter` when the chain write failed; child terminated | `launch.rs:2501`; `agent_record_write_failure_refuses_and_reconciles`, `agent_record_session_id_mismatch_refuses`, `agent_receipt_fail_chain_write_refuses_agent` |
| A write or read-write capability handle requested for a path inside the receipt sink (any session) | `Sandbox initialization failed: Windows supervisor refused a write handle inside the receipt sink` | `open_windows_supervisor_path`, `crates/nono-cli/src/exec_strategy_windows/supervisor.rs:1418` |

**Proxy responses (HTTP, to the child).** These are wire responses, not process errors.

| Condition | Response | Source |
|---|---|---|
| Any malformed request header block (section 3 (e)), or a forward-HTTP `Host` that differs from the request-target authority | `HTTP/1.1 400 Bad Request`, `Content-Length: 0`, `Connection: close` | `server.rs:1672`, `:1371` |
| Request line, header block or body not received within the deadline | `HTTP/1.1 408 Request Timeout`, `Content-Length: 0`, `Connection: close` | `server.rs:1548`, `reverse.rs:51` |
| Body over the size limit | `413` | `body_or_refuse`, `reverse.rs` |
| Wrong or missing session token, or an expired key | `401` | `reverse.rs`, `deny_session_expired` `:123` |
| CONNECT or forward HTTP to an injected host, or to a malformed host in an agent session | `403` | `server.rs:930` |

Tests: `agent_profile_*`, `agent_launch_refuses_*` (client and daemon),
`agent_launch_refusal_is_placed_before_launch_in_handle_launch`, `agent_refusal_*`, the nine
`agent_refusal_e2e_*` modes, `agent_msg_*`, and the built-binary tests in
`crates/nono-cli/tests/agent_session_cli.rs` (4).

The remediation code attached to every `LayerAttestationFailed`, including a mint refusal, is
`ClearStaleLayerResidue` (`error.rs:552`, open item WR-14). For a mint refusal there is no stale
residue; the operative information is the reason string.

---

## 6. Spec deviations and trust model

### 6.1 D-01: injection uses per-service reverse routes, not CONNECT-host matching

**To the spec owner.** NONO v0.4.2 section 3 says matching "is on the exact host the child connects to
through the proxy (CONNECT host, case-insensitive, no wildcard)". That is not what was built. The
fork's nono-proxy does not terminate TLS: a CONNECT is a blind tunnel and the upstream TLS-interception
code is not ported (`ProxyHandle::intercept_ca_path` returns `None`, `server.rs:115-117`). A proxy that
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
(`DIR_SUPERVISOR_EXTRA`, `agent_session_files.rs:65`), so `.end.json` can be written after the child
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
   `agent_session_files.rs:478`; `grant_child_read`, `:447`). Because `OW` is applied at creation and at
   the final seal, no later re-grant exists for it to break.
3. **The supervisor's record hold.** DELETE and FILE_DELETE_CHILD are **not** covered by the
   restricted-SID pass: the plan 126.1-19 live probe showed a `WriteRestricted` child deleting both
   record files when only the DACL protected them. The supervisor therefore opens both files with
   `FILE_SHARE_READ` only and keeps the handles for the child's lifetime (`hold_records`,
   `agent_session_files.rs:505`, share mode at `:549`; `RecordHold`). While the hold lives, any open
   that asks for DELETE or write fails with a sharing violation (`agent_files_acl_record_hold_blocks_delete`),
   so the records cannot be deleted or renamed. **The hold is the only thing standing between the child
   and a delete or rename.** If the supervisor is hard-killed (TerminateProcess, crash, power loss) the
   handles close with it; the only remaining guard is the job object's kill-on-close of the child, so a
   child could delete its records in the window between the supervisor's death and its own termination.
4. **A structural check.** After the grants and the seal the gate runs `verify_record_dacls`
   (`agent_session_files.rs:523`, `check_record_dacls` `:579`), a trustee allowlist: the DACL must be
   protected, hold only allow and deny ACEs without inheritance flags, and name only SYSTEM,
   Administrators, the user, `OW` and the declared child SIDs, each within its maximum mask; `OW` is
   required on every file and on the sealed directory; the directory may hold only the three record
   names; an empty child-SID list is refused. The launch is refused if any check fails. (This replaces
   `verify_no_child_write`, which could not see the SIDs the child writes through, B-WR-01.)
5. **A foreign `.end.json`.** If `<sid>.end.json` already exists when the supervisor writes it, the
   file is moved aside as `.end.json.foreign` (then `.foreign.1`, ...) with `nono_security` logging, and
   the genuine record is written (`write_end_record`, `agent_session.rs:450`).
6. **No write handle into the sink.** A Write or ReadWrite capability request inside
   `%ProgramData%\nono\receipts` is refused for every session, before and after the open
   (`open_windows_supervisor_path`, `supervisor.rs:1418`). Residual: a hard link to a sink file from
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
`services.gateway` entry, even when `gateway` is not in `inject_on` (`profile/agent.rs:361`). The
gateway is checked against the network allowlist **whenever it is in `inject_on`**, like every other
injected service (`validate_inject_allowlist`, `profile/agent.rs:405`; test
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
(`profile/agent.rs:52`, pinned by `agent_user_key_schemes_pinned_to_measurement`). The body must be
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

**Origin rule (plan 126.1-21, B-WR-10 / B-WR-09).** `nono run` honours an agent block only from a
profile the local user authored: the user profile directory or an explicit file path
(`ProfileOrigin::UserProfileDir`, `ExplicitFile`; `may_carry_agent`, `profile/mod.rs:3177`, no wildcard
arm). A pack store profile, a registry pack and the built-in policy are refused
(`check_agent_block`, `profile/mod.rs:3201`), because the agent block chooses where the user key is
sent (the gateway) and where it is read from. A built-in agent block is no longer dropped silently: the
policy forwards it and the origin rule then refuses it (tests `agent_profile_origin_matrix`,
`agent_profile_builtin_block_forwarded`, `agent_profile_builtin_three_consumers_agree`). Inspection
commands (`load_profile_for_inspection`) can still read the block. A profile that cannot be resolved
is treated as an agent profile by the launch-shape checks and never auto-pulls a registry pack
(`profile_agent_status`, `agent_profile_status_fails_closed`).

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
`agent_session_files.rs:68`; `grant_child_read`, `:447`). `.end.json` has no child ACE and is not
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
acl_listing_unchanged=true allowlist_check=Ok(())`. The operator run for REQ-END-25 is
`scripts/uat-126.1-req-end-25.ps1` (it fails unless the four denial fields are `true`), recorded in
`.planning/phases/126.1-agent-key-session-contract/126.1-UAT.md`.

**O1 (AppContainer `token_arm` on `EntryPath::DirectCli`): documented, not changed (D-15), and now
refused for agent sessions.** The `TokenArm` enum is unchanged (pinned by
`token_arm_variants_are_pinned_d15`, `crates/nono-cli/src/exec_strategy_windows/layer_registry.rs`).
`select_windows_token_arm` (`launch.rs:1636`) has no AppContainer arm. For `nono run`:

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
| Console Ctrl-handler revoke | Never fired by a real console event; unit test only (`agent_end_record_handler_path_uses_registered_ctx`). |
| Bad `key_id` refusal | Unit level only (`agent_refusal_key_id_uppercase`, `agent_refusal_key_id_short`); the stub cannot script it end to end. |
| Supervisor hard kill | Leaves TTL expiry as the only revoke; no `.end.json`. It also drops the record hold, so only the job-object kill of the child remains between a still-running child and a delete or rename of its records (6.2). |
| Panic revoke is best effort | `try_lock` plus its own `Once`; a double panic, a stack overflow, a direct abort, or a panic while the registration slot or revoke lock is held leaves only TTL expiry (section 1). |
| Chain write failure on a refusal path | No receipt of any kind is written (no projection, no chained record), only `.end.json` if that succeeds. The post-mint `Refused` receipt carries its live rows as `Unconfirmed` (null handles). |
| Forward-HTTP audit paths | The structured audit event store still records the inbound request path (phantom-redacted, query redacted) for forward HTTP to non-injected hosts (`log_l7_request` from `server.rs:1519`) and for non-session routes. Session audit events are path-free only for agent session routes (A-WR-07). |
| Unbounded request line | `read_request_head` uses an unbounded `read_line` for the request line (`server.rs:1570`): memory is not bounded there; the header block size and all read deadlines are. |
| SNI fronting inside a blind CONNECT tunnel (A-WR-01 (d)) | Accepted residual, section 6.1; mitigation is exact allowlist entries, no wildcards over the service zone, no IP literals. |
| `on_behalf_of` rule is a negative predicate | `[ASSUMED]` until popeye confirms a positive user-principal format (A1). |
| Per-user secret stores other than Credential Manager | Unmeasured. The `WriteRestricted` child can read Credential Manager (plan 126.1-21), so it does not isolate the per-user credential API; DPAPI-protected data and similar were not tested. |
| Launch latency from DACL propagation (deferred item 1, plan 21) | Granting the package SID read-attributes on a user-owned ancestor of the program (`AppliedAncestorReadAttributesGuard`, plan 77-01) can re-propagate inheritance over a large user-owned tree: a program under a big build tree took more than 10 minutes to spawn on the dev host, and a temp-dir program about 137 s. A launch-latency defect for confined programs in large user-owned trees, not specific to agent sessions; see `deferred-items.md`. |
| Leaked dead-SID ACEs (deferred item 2) | `C:\Users\OMack\nono`, `target`, `target\debug` and `target\debug\deps` carry ACEs for per-run package SIDs that no longer exist (killed test runs skip the guard's revert). They grant rights only to dead SIDs and were not cleaned up. |
| `env://` variable name in a debug log (deferred item 3) | `nono::keystore::load_from_env` logs the variable name at debug level on a successful load, so `-vv` shows it. The agent session module's own errors and logs are scheme-only. |
| Built-in profiles with an agent block | `policy.rs` now forwards the agent block of an embedded built-in profile and the origin rule refuses it (6.4). No shipped built-in carries one. |
| `pid = 0` invariant | Test-only check; no runtime guard in `emit_enforcement_receipt`. |
| Remediation code for mint refusals | `ClearStaleLayerResidue` (WR-14); not specific to agent-key refusals. |
| Test-only feature in release builds | CI asserts that `nono-sandbox-proxy`'s `test-support` feature is absent from the normal dependency graph of `nono-sandbox-cli` (`cargo tree -p nono-sandbox-cli -e normal,features -i nono-sandbox-proxy`, step "Assert release graph excludes proxy test-support" in `.github/workflows/ci.yml`). |

### [ASSUMED] ledger

| ID | Assumption | Owner who must confirm | State |
|---|---|---|---|
| A1 | Popeye wire format: paths, `Authorization: Bearer <user key>`, JSON field names, RFC 3339 `expires_at`, DELETE revoke (section 6.5); `on_behalf_of` agent-shape refusal | popeye owner | `[ASSUMED]`, isolated in `mod wire` |
| A2 | Injected header on gateway/hometown/olive is `Authorization: Bearer <agent key>` | gateway, hometown and olive service owners | `[ASSUMED]`; header constant `INJECT_HEADER` at `session_route.rs:35` |
| A3 | AppContainer child can traverse `%PROGRAMDATA%\nono\receipts` after grants on the per-session directory; ancestors may need an admin grant | nono owner (measure); Liam (O1 run) | `[ASSUMED]`, unmeasured; moot while AppContainer is refused for agent sessions |
| A4 | Create, write, then apply a protected DACL keeps the creating handle writable and blocks fresh writes | nono owner | Measured (`126.1-SPIKE-ACL.md`) |
| A5 | Every detached shape (`--detached`, internal supervisor, `NONO_DETACHED_LAUNCH`) is refused for agent sessions | nono operator | Implemented in `nono run` and in the foreground preflight; operator confirms |
| A6 | `agent.services.gateway` is required for every agent profile; it is exempt from the allowlist rule **only when it is not in `inject_on`**, and checked like any other service when it is | nono operator, Liam owner (Liam's profile must add it) | Implemented (updated by plan 126.1-17); operator confirms |
| A7 | Directory ACL grants the supervisor create/delete-child for `.end.json`; the child's protection is the `WriteRestricted` arm, `OW` ACEs and the supervisor record hold (6.2) | nono operator | Implemented and live-measured for `WriteRestricted` (plan 126.1-19); operator confirms |
| A8 | `AgentKeyInjection` uses `ConfirmedByEnforcingComponentReport` with its own evidence channel | nono owner | Implemented (`layer_registry.rs`) |
| A9 | After a successful mint, a launch refused later still revokes, writes a `Refused` receipt if none exists, and writes `.end.json`; `.agent.json` absent | nono operator | Implemented (plan 126.1-20); operator confirms |
| A10 | Refuse an `expires_at` in the past or beyond requested TTL + 60 s | popeye owner | Implemented (`agent_session.rs:74`, `:199`) |
| A11 | `--purpose` without an agent profile refuses (stricter than spec); agent profile without `--purpose` refuses (spec) | spec owner | Implemented |
| A12 | `AgentId` has the single variant `liam`; unknown `agent_id` refuses | spec owner | Implemented (`receipt.rs:420-438`) |
| A13 | The allowlist check uses the proxy's own matcher (`HostFilter::try_new_strict` + `check_name`) | nono owner | Implemented; wildcard, spelling, lookalike and apex cases tested (plan 04) |
| A14 | OWNER RIGHTS ACE removes the owner's implicit WRITE_DAC | nono owner | Measured. First read as "therefore not used"; plan 126.1-19 uses the effect deliberately: `OW` on every file at creation and on the directory at the seal, after every grant (6.2) |
| A15 | An agent session may run only on a token arm that has been measured; the allowlist is `AGENT_SESSION_MEASURED_ARMS` = `[WriteRestricted]` | nono owner | Implemented (plan 126.1-18); adding an arm needs a live measurement |
| A16 | `user_key` may come only from `env://`; `keyring://` is excluded because a `WriteRestricted` child can read Credential Manager | nono owner | Measured 2026-10-23 (plan 126.1-21) |
| A17 | An agent block is honoured only from a local user profile (user profile directory or explicit file path) | nono operator | Implemented (plan 126.1-21); operator confirms |
| - | JSON field names of the `agent` block and the 86400 s TTL cap (section 6.4) | Liam owner (profile), spec owner | `[ASSUMED]` translation |
