# Agent-Key Session Contract (nono Phase 126.1)

**Status:** Implemented on Windows; live real-popeye run outstanding (Liam gate 1)
**Phase:** 126.1 - Agent-Key Session Contract (NONO v0.4.1 sections 3-4, v0.4.2 sections 2-3, v0.4.3 sections 3-9)
**Date:** 2026-10-22
**Audience:** the Liam owner (consumer, gate 1) and the spec owner (NONO v0.4.x)
**Verified against:** branch `milestone/v2.13-carryforward-closeout`, commit `f6a03112` and later

Every statement below was checked against the code at the cited `file:line` or against the named
test. Paths are relative to the repo root. `crates/nono-proxy` is the package `nono-sandbox-proxy`,
`crates/nono-cli` is `nono-sandbox-cli` (binary `nono`, no lib target), `crates/nono` is
`nono-sandbox`. Items marked `[ASSUMED An]` are not confirmed by their owner; see section 8.

---

## 1. What nono does per session

Command: `nono run --profile <agent profile> --purpose <purpose> -- <agent command>`
(`--purpose` is on `RunArgs`, `crates/nono-cli/src/cli.rs:2838`). Windows only.

`prepare_agent_launch` (`crates/nono-cli/src/exec_strategy_windows/agent_session.rs:614`) runs these
steps in this order; no child process exists during any of them:

1. **Validate.** The profile `agent` block (`validate_agent_config`, `crates/nono-cli/src/profile/agent.rs:207`)
   and every non-gateway `inject_on` FQDN against the final proxy allowlist
   (`validate_inject_allowlist`, `profile/agent.rs:284`, using the proxy's own `HostFilter` matcher).
2. **Create the per-session directory** `%PROGRAMDATA%\nono\receipts\<sid>\` (`SessionDir::create`,
   `crates/nono-cli/src/agent_session_files.rs:130`). A pre-existing directory or junction is refused
   (`create_dir`, not `create_dir_all`, `agent_session_files.rs:150-154`).
3. **Mint.** Load the user key from the profile's credential URI into `Zeroizing` memory
   (`agent_session.rs:223`), derive the exchange base URL `https://<agent.services.gateway>` or take the
   HKLM override `HKLM\SOFTWARE\Policies\nono\AgentKeyExchangeUrl` (`agent_session.rs:111`,
   `crates/nono/src/machine_policy.rs:325`), and make exactly one exchange call
   (`AgentKeyClient::mint`, `crates/nono-proxy/src/agent_key.rs`: single attempt, no retry, no cache,
   redirects refused, 10 s timeout `agent_key.rs:28`, 64 KiB response cap `agent_key.rs:27`).
   The response is refused unless `principal_type == "agent"`, `agent_id` and `purpose` equal the
   request, and `on_behalf_of` is non-empty, not `agent:`-prefixed and not the agent id
   (`check_response`, `agent_key.rs:167-182`); `key_id` must parse as a lowercase canonical UUID and
   `expires_at` must be RFC 3339, after now and no later than now + TTL + 60 s
   (`validate_minted`, `agent_session.rs:179-205`) [ASSUMED A10]. On a refusal after popeye already
   minted a key, nono revokes that key best effort before returning the error (`agent_session.rs:269-277`).
   On success the console control handler is installed (`agent_session.rs:228`).
4. **Arm the revoke guard** with the session directory (`agent_session.rs:633`). From here every early
   return drops the guard, which revokes and writes `.end.json`.
5. **Start the proxy** with one injecting reverse route per `inject_on` service
   (`start_proxy_runtime_with_session`, `crates/nono-cli/src/proxy_runtime.rs:726`;
   `start_with_session_routes`, `crates/nono-proxy/src/session_route.rs:208`).
6. **Build the child env and context** from the proxy's actual bound port (`agent_session.rs:642-675`).

Then the child is created suspended. Before `ResumeThread`, the attestation gate writes the chained
receipt record, `<sid>.receipt.json`, `<sid>.agent.json`, grants the child read on those two files and
runs the structural no-write check (`write_agent_projections`,
`crates/nono-cli/src/exec_strategy_windows/launch.rs:2400-2436`). Any failure there appends a
corrective `Refused` chain record, deletes `.agent.json`, rewrites `.receipt.json` as `Refused`, and the
suspended child is terminated (`launch.rs:2441-2470`).

**Revoke.** `finish_agent_session` runs after `execute_direct` and after `execute_supervised_runtime`
return, before the after-hook and `std::process::exit` (`crates/nono-cli/src/execution_runtime.rs:39`,
`:754`, `:856`; source-scan gate `agent_wiring_every_exit_site_follows_a_finish_call`). The revoke runs
at most once across `finish`, `Drop` and the console handler (`run_revoke_once`,
`agent_session.rs:314`), with a 4 s timeout (`agent_key.rs:29`), and writes `<sid>.end.json` with
`key_revoked` true or false (`agent_session.rs:330-345`). The console handler covers
`CTRL_C/BREAK/CLOSE/LOGOFF/SHUTDOWN` and returns FALSE so default termination still happens
(`agent_session.rs:442-454`).

**Not guaranteed.** A hard kill of the supervisor (TerminateProcess, crash without unwinding) runs none
of the three triggers. The agent key then stays valid until its TTL expires; no `.end.json` is written.
The console-handler path has not been fired by a real console event; it is covered by the unit test
`agent_end_record_handler_path_uses_registered_ctx`, which calls the handler body over a private slot.

---

## 2. Child environment

The child receives these variables (env block built by `build_child_env_from`,
`launch.rs:778`; pinned end to end by `agent_record_e2e_child_env_keeps_proxy_vars_and_loopback_no_proxy`,
`crates/nono-cli/src/exec_strategy_windows/agent_e2e_tests.rs:605`):

| Variable | Value | Source |
|---|---|---|
| `NONO_RECEIPT_PATH` | `%PROGRAMDATA%\nono\receipts\<sid>\<sid>.receipt.json` (absolute) | `agent_session_files.rs:40`, `:103-111` |
| `NONO_AGENT_RECORD_PATH` | `%PROGRAMDATA%\nono\receipts\<sid>\<sid>.agent.json` (absolute) | `agent_session_files.rs:42`, `:103-111` |
| `NONO_SERVICE_<NAME>_URL` | `http://127.0.0.1:<port>/svc/<service_id>`, one per `inject_on` entry | `session_route.rs:83-93` |
| `NONO_PROXY_TOKEN` | the per-run proxy session token (64 hex chars) | `crates/nono-proxy/src/server.rs:208`; `test_proxy_env_vars` |
| `HTTP_PROXY`, `HTTPS_PROXY`, `http_proxy`, `https_proxy` | `http://nono:<session token>@127.0.0.1:<port>` | `server.rs:175`, `:204-213` |
| `NO_PROXY`, `no_proxy` | `localhost,127.0.0.1` plus any bypass hosts | `server.rs:177-201` |
| `NONO_NO_PROXY` | canonical form of the same bypass list | `server.rs:207` |
| `NODE_USE_ENV_PROXY` | `1` | `server.rs:222` |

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
time; `validate_phantom_token`, `crates/nono-proxy/src/reverse.rs:1407-1440`). Never send a service key.
The proxy removes that header, injects `Authorization: Bearer <agent key>` [ASSUMED A2]
(`session_route.rs:35`, `:55-75`) and forwards to `https://<service FQDN><upstream path>` on port 443,
verified against the system/webpki roots with exact hostname matching (D-03;
`session_route_upstream_hostname_mismatch_is_refused`). Proven at proxy-crate level by
`session_route_injects_agent_key_on_hometown` (`session_route.rs:696`) and
`session_route_olive_carries_the_same_session_key`. Responses observed by tests:

- wrong or missing session token: 401, nothing forwarded (`session_route_wrong_session_token_is_refused_and_not_forwarded`);
- key past `expires_at`: 401 with an empty body, nothing forwarded, never re-minted
  (`reverse.rs:258-282`; `agent_key_injection_e2e_expired_key_is_401_and_never_reminted`);
- `/svc/<service>` for a service not in `inject_on`: the connection is closed with no response and
  nothing is forwarded (`agent_record_e2e_service_not_in_inject_on_has_no_env_var_and_no_route`).

`127.0.0.1` is in `NO_PROXY`, so an HTTP client that honours `NO_PROXY` connects to the route directly
rather than through `HTTP_PROXY`.

**Variables removed from the inherited environment** of an agent session's child, matched ASCII
case-insensitively (`is_agent_scrubbed_env_name`, `launch.rs:745-752`): `NONO_RECEIPT_PATH`,
`NONO_AGENT_RECORD_PATH`, every name starting with `NONO_SERVICE_`, and the variable named by an
`env://NAME` user-key URI (`denied_env_for`, `agent_session.rs:127`). nono's own values are appended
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
(`proxy_runtime.rs:831-833`) and then appends the `NONO_SERVICE_*` variables (`proxy_runtime.rs:841`).
Tests: `agent_record_e2e_child_env_keeps_proxy_vars_and_loopback_no_proxy`
(`agent_e2e_tests.rs:605`, perturbation-checked: removing the loopback seed in `server.rs` made it
fail), `test_proxy_env_vars` (`server.rs:2293`).

**(b) `NO_PROXY` is NOT empty.** It is seeded with `localhost,127.0.0.1` (`server.rs:186-187`), then
any bypass hosts are appended (`server.rs:194-196`). The seed is cleared only when
`managed_loopback_upstream` is true (`server.rs:190-193`), and `start` always sets it false in this
fork (`server.rs:771`); session routes target `https://<fqdn>` upstreams, never loopback. An injected
FQDN is never a `NO_PROXY` entry (asserted by the test above). Tests:
`test_no_proxy_empty_when_no_non_credential_hosts` (`server.rs:2894`, asserts exactly
`localhost,127.0.0.1`), `no_proxy_pipeline_preserves_localhost_and_loopback_bypass` (`server.rs:2930`),
`test_no_proxy_excludes_credential_upstreams` (`server.rs:2858`).

**(c) CONNECT refusal scope is the `inject_on` FQDNs only (D-02).** The host-only predicate
`RouteStore::session_injected_host` (`crates/nono-proxy/src/route.rs:345-355`) normalises the host
(any port, case, trailing dot, IDNA spelling) and matches only the injected FQDNs; an unnormalisable
host also counts as injected; an IP literal never matches. It is OR'd into the CONNECT gate
(`server.rs:1496-1502`, 403, audit category `SessionInjectedHostBypass`) and applied to absolute-form
forward HTTP (`server.rs:1130-1143`). Every other host follows the profile network allowlist as before.
Tests: `session_route_connect_refusal_spelling_table`, `session_route_connect_refusal_idn_spelling`,
`session_route_connect_refusal_forward_http_table`, `session_route_connect_refusal_non_injected_host_still_tunnels`
(`session_route.rs:1258`), `agent_connect_e2e_injected_fqdn_refused_in_every_spelling`,
`agent_connect_e2e_non_injected_hosts_are_not_refused_by_the_session_gate`. A `gateway` FQDN that is in
`agent.services` but not in `inject_on` is not refused by this gate.

**(d) No `NONO_SERVICE_*` variable exists for a service outside `inject_on`, and inherited
`NONO_SERVICE_*` variables are scrubbed.** `session_service_env_vars` emits exactly one pair per
`inject_on` service (`session_route.rs:83-93`); `ProxyHandle::env_vars` emits none and no `*_BASE_URL`
for session routes (`session_route_handle_env_has_only_d04_vars_no_base_url`, `session_route.rs:376`).
Inherited names with the `NONO_SERVICE_` prefix are dropped case-insensitively (`launch.rs:745-752`).
Tests: `agent_record_e2e_service_not_in_inject_on_has_no_env_var_and_no_route` (`agent_e2e_tests.rs:560`),
`agent_record_e2e_spoofed_contract_variables_do_not_reach_the_child` (`agent_e2e_tests.rs:585`),
`agent_env_scrub_removes_spoofed_contract_variables` and `..._case_insensitively_by_prefix_class`
(`launch.rs`).

**Network egress outside the proxy.** With an active proxy, nono sets the capability network mode to
`ProxyOnly { port }` (`proxy_runtime.rs:825`). On Windows that mode is enforced by the existing WFP
backend selection (`crates/nono-cli/src/exec_strategy_windows/network.rs:1642-1645`). That enforcement
is not part of this phase and no phase 126.1 test exercises it.

---

## 4. Receipt and records

**Enforcement receipt.** `schema_version = 2` (`RECEIPT_SCHEMA_VERSION`, `crates/nono/src/receipt.rs:252`)
with 14 census rows; `LayerId::AgentKeyInjection` is the 14th (`receipt.rs:131`, `:153`). The row is
`Confirmed` for a launched agent session (`launch.rs:2032`), `Unconfirmed` for a refused mint and
`NotApplicable` for a non-agent session (tests `agent_key_injection_e2e_confirmed_schema2_with_14_rows`,
`agent_key_injection_e2e_mint_failure_is_unconfirmed_refused_pid_zero`,
`agent_key_injection_e2e_non_agent_session_is_not_applicable`).

**`pid = 0` (D-07).** `pid = 0` means the session never spawned. It occurs only on a `Refused` receipt
(`receipt.rs:289-293`; producer `build_unspawned_refusal_receipt`, `launch.rs:2707-2730`). The
invariant is enforced by a test-only check (`receipt_pid_invariant_holds`, `launch.rs`, `cfg(test)`),
not by a runtime guard. Liam's `validate_startup` checks `pid` before `outcome`, so a refused receipt
surfaces there as a `pid` error. This is harmless because Liam is never launched on a refused session.

**`AgentSessionRecord`** (`receipt.rs:536-559`, `schema_version = 1`, `AGENT_RECORD_SCHEMA_VERSION`,
`receipt.rs:315`; 11 fields, `deny_unknown_fields`): `schema_version`, `session_id`, `agent_id`,
`purpose`, `key_id` (lowercase UUID string), `key_expires_at_unix`, `injected_on`, `direct_gateway`
(true only when `inject_on` contains `gateway`, `agent_session.rs:255`), `profile_version`, `proxy_port`,
`written_at_unix` (supervisor clock). Validated against Liam's vendored
`contracts/agent-record.schema.json` (`crates/nono-cli/tests/agent_record_schema.rs`;
`agent_record_e2e_values_equal_exchange_response_and_profile`).

**`SessionEndRecord`** (`receipt.rs:563-575`, `schema_version = 1`): `schema_version`, `session_id`,
`key_id`, `key_revoked`, `ended_at_unix`.

**When each file exists** (all under `%PROGRAMDATA%\nono\receipts\<sid>\`):

| Situation | `.receipt.json` | `.agent.json` | `.end.json` | Chained `<sid>.jsonl` record |
|---|---|---|---|---|
| Allowlist or profile validation refused (before step 2) | no | no | no | no |
| Mint refused (step 3) | yes, `Refused`, `pid = 0` | no | no | yes, `Refused` |
| Minted, then a later step or gate layer refused | yes, `Refused` | no (deleted if written) | yes | yes, `Refused` |
| Launched and ran | yes, `Ran` | yes | yes, after the child exits | yes, `Ran` |
| Supervisor hard-killed while running | yes | yes | no | yes |

Sources: `prepare_agent_launch` (`agent_session.rs:614-680`), `emit_unspawned_refusal_receipt_in`
(`launch.rs:2752-2778`), `reconcile_agent_projections` (`launch.rs:2441`), tests
`agent_refusal_e2e_http_500` and the eight other `agent_refusal_e2e_*` modes,
`agent_end_record_e2e_session_abandoned_before_the_gate_still_revokes` [A9],
`agent_files_acl_e2e_refused_session_has_receipt_only`.

**Plain projections and the chained sink (D-05).** The hash-chained sink
`%PROGRAMDATA%\nono\receipts\<sid>.jsonl` remains the tamper-evident record (`nono receipt verify`,
`list`, `show`). Each line is `{sequence, prev_head, leaf_hash, chain_head, receipt}`. The three files
in the per-session directory are plain projections and are not chained. `.receipt.json` holds exactly
the bytes that were hashed into the chain record (`emit_enforcement_receipt_bytes`, `launch.rs:2310`),
so `hash_receipt_event(<.receipt.json bytes>)` equals that record's `leaf_hash`
(`agent_record_receipt_json_hash_equals_chain_leaf_hash`, `launch.rs:6541`). On a refusal after the
`Ran` record was written, the chain gains a corrective `Refused` record and `.receipt.json` is rewritten
to the `Refused` bytes.

**Content-free.** None of the three record types carries key material, `on_behalf_of` or hostnames
(`crates/nono-cli/tests/receipt_content_free_scan.rs`, 13 passed in plan 12). The sentinel scan
`agent_sentinel_full_run_neither_key_in_log_files_env_or_argv` finds neither the user key nor the
agent key in tracing output, any file under the sink, the child env block or the command line.

---

## 5. Refusals

Every refusal happens before a child process exists, except the gate refusals, which terminate the
suspended child before it runs. `ConfigParse` errors print as `Configuration parse error: <msg>`,
`ProfileParse` as `Profile parse error: <msg>`, `SandboxInit` as `Sandbox initialization failed: <msg>`,
`LayerAttestationFailed` as `Startup self-attestation failed for layer AgentKeyInjection: <reason>`,
`PolicyLoadFailed` as `Machine policy load failed: <reason>` (`crates/nono/src/error.rs:77`, `:140`,
`:158`, `:275`, `:411`). Agent-profile messages carry the prefix `agent profile: ` (`profile/agent.rs:173-175`).

Three messages contain a run of literal spaces in the middle, marked `[spaces]` below (string
continuation without a trailing backslash in the source). Match on a substring that does not span the
run, for example `declares an agent block`.

| Condition | Message | Source |
|---|---|---|
| Agent profile or `--purpose` on Linux/macOS (D-13) | `agent sessions are Windows-only in this release` | `profile/agent.rs:112` |
| `--purpose` with a profile that has no agent block (A11) | `agent profile: --purpose requires an agent profile (the selected profile has no agent block)` | `profile/agent.rs:150` |
| Agent profile without `--purpose` | `agent profile: an agent profile requires --purpose <PURPOSE> (valid purposes: servicing, origination, collections, analytics, marketing, compliance-review, internal-support)` | `profile/agent.rs:152-155` |
| Agent profile with `--detached` (A5) | `agent profile: agent sessions cannot be run with --detached (the session key lifetime is bound to the foreground supervisor)` | `profile/agent.rs:156-158` |
| Unknown purpose, wrong case, surrounding whitespace | `agent profile: unknown --purpose (valid purposes: ...)` | `profile/agent.rs:164-167` |
| Agent profile loaded by any command other than `nono run` (`shell`, `wrap`, `learn`, `proxy`) | `profile '<name>' declares an agent block; agent sessions are only[spaces]supported by `nono run` (fail-secure: not started)` | `profile/mod.rs:3176` |
| `nono agent launch` with an agent profile, client side (D-14) | `nono agent launch: profile '<name>' declares an agent block; agent sessions are[spaces]only supported by `nono run` (D-14) (fail-secure: no request was sent)` | `agent_cli.rs:638` |
| Same, daemon side | `error: profile '<name>' declares an agent block; agent sessions are only[spaces]supported by `nono run` (D-14) (fail-secure: agent not launched)` | `agent_daemon/control_loop.rs:67` |
| No active network proxy for the agent session | `agent sessions require an active network proxy with an allowlist covering the[spaces]injected services` | `proxy_runtime.rs:708` |
| Unknown `agent_id` (only `liam` is known, A12) | `agent profile: agent.agent_id is not a known agent` | `profile/agent.rs:209` |
| `purpose_source` other than `launch_arg` | `agent profile: agent.purpose_source must be "launch_arg" (no other source is supported)` | `profile/agent.rs:213` |
| `key_ttl_seconds` 0 or above 86400 | `agent profile: agent.key_ttl_seconds must be between 1 and 86400` | `profile/agent.rs:217-221` |
| Empty `user_key` | `agent profile: agent.user_key must be a non-empty credential URI` | `profile/agent.rs:224` |
| Empty `inject_on` | `agent profile: agent.inject_on must name at least one service` | `profile/agent.rs:228` |
| `inject_on` or `services` key outside gateway/hometown/olive | `agent profile: agent.inject_on contains a service outside {gateway, hometown, olive}` / `agent profile: agent.services contains a key outside {gateway, hometown, olive}` | `profile/agent.rs:234`, `:243` |
| Services value is a wildcard, IP literal or not a plain domain | `agent profile: agent.services.<svc> must be a concrete domain, not a wildcard` / `... must be a plain domain name, not an IP literal` / `... is not a plain domain name (<class>)` | `profile/agent.rs:180-197` |
| No `agent.services.gateway` (A6) | `agent profile: agent.services.gateway is required (the exchange endpoint is derived from it)` | `profile/agent.rs:252` |
| `inject_on` service with no `services` entry | `agent profile: agent.inject_on names '<svc>' but agent.services has no entry for it` | `profile/agent.rs:256-260` |
| Injected FQDN not on the network allowlist | `agent profile: agent.services.<svc> (<fqdn>) is not on the network allowlist; refusing to inject a key` | `profile/agent.rs:301-304` |
| Malformed HKLM `AgentKeyExchangeUrl` | `Machine policy load failed: AgentKeyExchangeUrl must be https://<host>[...]` (or the other `validate_agent_key_exchange_url` reasons) | `machine_policy.rs:364-367` |
| User key cannot be loaded from its URI | the keystore error; popeye is never contacted | `agent_session.rs:223`; `agent_refusal_missing_user_key_never_contacts_popeye` |
| Popeye transport failure, timeout, non-2xx, redirect, malformed body, non-agent principal, different `agent_id`, different `purpose`, invalid `on_behalf_of` | `Startup self-attestation failed for layer AgentKeyInjection: agent key mint refused: <popeye transport error: ...| popeye request timed out | popeye returned HTTP <n> | popeye redirect refused | popeye response malformed | popeye returned a non-agent principal | popeye returned a different agent_id | popeye returned a different purpose | popeye on_behalf_of invalid>` | `agent_session.rs:63-66`, `agent_key.rs:35-60` |
| Bad `key_id`, bad or out-of-range `expires_at` | `Startup self-attestation failed for layer AgentKeyInjection: popeye key_id is not a canonical lowercase UUID` / `popeye expires_at is not an RFC 3339 timestamp` / `... is before the unix epoch` / `... is not in the future` / `... is beyond the requested lifetime (+60 s)` | `agent_session.rs:185-203` |
| Gate: projections cannot be written, granted or verified; session id mismatch | `LayerAttestationFailed` for the agent session files; child terminated | `launch.rs:2400-2436`; `agent_record_write_failure_refuses_and_reconciles`, `agent_record_session_id_mismatch_refuses` |

Tests: `agent_profile_*` (44 in plan 07), `agent_launch_refuses_*` (client 3, daemon 4),
`agent_launch_refusal_is_placed_before_launch_in_handle_launch` (`control_loop.rs:1132`),
`agent_refusal_*` (26), the nine `agent_refusal_e2e_*` modes, and the built-binary tests in
`crates/nono-cli/tests/agent_session_cli.rs` (4).

The remediation code attached to every `LayerAttestationFailed`, including a mint refusal, is
`ClearStaleLayerResidue` (`error.rs:552`, open item WR-14). For a mint refusal there is no stale
residue; the operative information is the reason string.

---

## 6. Spec deviations

### 6.1 D-01: injection uses per-service reverse routes, not CONNECT-host matching

**To the spec owner.** NONO v0.4.2 section 3 says matching "is on the exact host the child connects to
through the proxy (CONNECT host, case-insensitive, no wildcard)". That is not what was built. The
fork's nono-proxy does not terminate TLS: a CONNECT is a blind tunnel and the upstream TLS-interception
code is not ported (`ProxyHandle::intercept_ca_path` returns `None`, `server.rs:115-117`). A proxy that
cannot see inside the tunnel cannot add a header to it. Injection therefore happens on plain-HTTP
reverse routes on loopback, one per `inject_on` service, at `/svc/<service_id>`
(`session_route.rs:1-21`). To keep the injecting route the only path to those services, CONNECT and
forward HTTP to an injected FQDN are refused in every host spelling (section 3 (c)). The spec's
security intent holds: the agent key is attached only to requests for the declared services and the
user key never reaches child traffic. The mechanism differs.

**To the Liam owner (change control).** Liam must:

1. read `NONO_SERVICE_<NAME>_URL` for each service it calls, and send requests to that URL plus the
   upstream path, not to `https://<service FQDN>` through `HTTPS_PROXY`;
2. authenticate to the local route with `Authorization: Bearer <NONO_PROXY_TOKEN>`, never a service key;
3. expect a 403 if it tries `CONNECT <injected FQDN>` through `HTTPS_PROXY`.

### 6.2 D-06 directory ACL (A7)

The per-session directory DACL grants the supervisor user create-file, delete-child and traverse in
addition to read (`DIR_SUPERVISOR_EXTRA`, `agent_session_files.rs:49`; `apply_dir_dacl`, `:214-228`),
so `.end.json` can be written after the child exits. The literal D-06 wording is "owner read". No SID
the child runs as receives any write-class right on the directory or any file.

### 6.3 `agent.services.gateway` is required (A6)

The exchange endpoint is derived from the gateway FQDN, so every agent profile needs a
`services.gateway` entry, even when `gateway` is not in `inject_on` (`profile/agent.rs:251-253`).
The gateway is exempt from the allowlist check (`profile/agent.rs:288`): the supervisor calls it, not
the child. Consequence: if `gateway` IS in `inject_on` and its FQDN is not on the allowlist, the
launch is not refused; requests on `/svc/gateway` then fail at the route's upstream leg (no key is
leaked). The v0.4.2 section 3 rule "a service FQDN is not on the profile's network allowlist" is
applied to `hometown` and `olive` only.

### 6.4 Profile field names (JSON translation of the spec TOML)

nono profiles are JSON with `additionalProperties: false`. The spec's `[agent]` / `[agent.services]`
TOML is translated to an `agent` object (`AgentConfig`, `profile/agent.rs:40-54`, schema `$def`
`AgentConfig` in `crates/nono-cli/data/nono-profile.schema.json`). Two fields are nono additions:
`user_key` (credential URI of the user key, D-08) and `profile_version` (u32, written to
`AgentSessionRecord.profile_version`). Example, as used by the profile tests
(`crates/nono-cli/src/profile/mod.rs:5622-5637`):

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
  "user_key": "keyring://nono/user-key",
  "profile_version": 1
}
```

The profile also needs an active filtering proxy whose allowlist covers `hometown` and `olive`
(`network.allow_domain` or a `network_profile`). The TTL cap of 86400 s is a nono choice
(`profile/agent.rs:31`).

### 6.5 Popeye wire format (A1)

POPEYE v0.4.1 section 2.1 leaves the interface to popeye. The adapter in `mod wire`
(`crates/nono-proxy/src/agent_key.rs:185-229`) is nono's assumption: POST to the base URL plus the
path constant `MINT_PATH` (`agent_key.rs:191`) with `Authorization: Bearer <user key>` and JSON body
`{agent_id, purpose, ttl_seconds, direct_gateway}`; response JSON
`{key, key_id, expires_at, agent_id, purpose, on_behalf_of, principal_type}` with `expires_at` in
RFC 3339; revoke is DELETE to the base URL plus `REVOKE_PATH_PREFIX` + `key_id`
(`agent_key.rs:192`), authenticated with the same user key, any 2xx counted as revoked.

---

## 7. O1 and O3

**O3 (receipt directory and ACL): resolved (D-06).** Directory
`%PROGRAMDATA%\nono\receipts\<sid>\`, where `%PROGRAMDATA%` must equal the OS known-folder
ProgramData root (`validate_and_join_sink_base`, `crates/nono-cli/src/receipt_sink.rs:369-390`).
Files `<sid>.receipt.json`, `<sid>.agent.json`, `<sid>.end.json`. Every object has a PROTECTED DACL
built from scratch (`agent_session_files.rs:182-228`): SYSTEM and Administrators full control, the
supervisor user read, plus create/delete-child/traverse on the directory only (6.2). The child gets
read only on `.receipt.json` and `.agent.json` (granted to `ExecConfig.package_sid` and
`ExecConfig.session_sid` when present) and traverse, read-attributes and synchronize on the directory
(`DIR_CHILD_TRAVERSE`, `agent_session_files.rs:52`; `grant_child_read`, `:323-342`). `.end.json` has no
child ACE and is not child-readable. Writer order is create-new, write through the creating handle,
then apply the protected DACL (spike A4, measured). OWNER RIGHTS is not used (spike A14, measured: it
strips the owner's WRITE_DAC). After the grants the gate runs `verify_no_child_write`
(`agent_session_files.rs:351-371`) and refuses the launch if any child SID holds a write-class right.

Evidence: structural tests `agent_files_acl_*` (14 unit, 3 e2e), including
`agent_files_acl_e2e_perturbation_granting_write_is_flagged`; and the live test `agent_files_acl_live`
(`agent_e2e_tests.rs:1476`, ignored by default, refuses an elevated shell). The live test spawns a real
`cmd.exe` through `execute_direct` -> `spawn_windows_child` with the production token arm. The child
fails to append to either record file and fails to create a file in the session directory; it reads
both files; a control file that grants the session SID write is written, so the probe is not blind.
It passed from a non-elevated shell on 2026-10-22 (plan 12) with `token_arm=WriteRestricted`. The
operator run for REQ-END-25 is `scripts/uat-126.1-req-end-25.ps1`, recorded in
`.planning/phases/126.1-agent-key-session-contract/126.1-UAT.md`.

**O1 (AppContainer `token_arm` on `EntryPath::DirectCli`): documented, not changed (D-15).** The
`TokenArm` enum is unchanged (pinned by `token_arm_variants_are_pinned_d15`,
`crates/nono-cli/src/exec_strategy_windows/layer_registry.rs:1545`). `select_windows_token_arm`
(`launch.rs:1636-1679`) has no AppContainer arm. For `nono run`:

- a non-PTY launch yields `WriteRestricted` (`launch.rs:1664-1668`), which is what the live test
  measured;
- a profile with `windows_low_il_broker: true` yields `BrokerLaunchNoPty` (`launch.rs:1656-1663`),
  which Liam rejects;
- a launch that allocates a PTY yields `BrokerLaunch` (`launch.rs:1645-1655`), which Liam rejects;
- `--detached` would yield `Null`, but agent sessions refuse `--detached` (section 5).

Liam measures the value an AppContainer DirectCli launch reports and records it; any new variant is a
later receipt-shape change.

---

## 8. Open items and gaps

| Item | Status |
|---|---|
| Upstream injection end to end | The agent key arriving at the service as `Authorization` is proven at proxy-crate level only (`session_route_injects_agent_key_on_hometown`, hermetic TLS upstream). It is not exercised end to end from the CLI: production routes verify `https://<fqdn>` against webpki roots and the CLI path has no loopback/CA seam. |
| Live run against a real popeye | Not done in this phase. Popeye exists as specs only, and the release binary cannot trust the test stub's certificate. This is Liam gate 1, owned by Liam. |
| Live probe arm | `agent_files_acl_live` ran on the `WriteRestricted` arm only. The AppContainer and `BrokerLaunchNoPty` arms are unmeasured. |
| AppContainer ancestor traverse (A3) | Unmeasured. `C:\ProgramData` carries no ALL APPLICATION PACKAGES ACE on this host (static SDDL, `126.1-SPIKE-ACL.md`), so an AppContainer child likely needs a one-time admin traverse grant on the ancestors to read the records. |
| Console Ctrl-handler revoke | Never fired by a real console event; unit test only (`agent_end_record_handler_path_uses_registered_ctx`). |
| Bad `key_id` refusal | Unit level only (`agent_refusal_key_id_uppercase`, `agent_refusal_key_id_short`); the stub cannot script it end to end. |
| Supervisor hard kill | Leaves TTL expiry as the only revoke; no `.end.json`. |
| Built-in profiles with an agent block | `policy.rs` maps the agent block of embedded built-in profiles to `None` (`crates/nono-cli/src/policy.rs:241`), so `nono run` would ignore, not refuse, a built-in agent block. No shipped built-in carries one. |
| In-memory audit event path | The structured network audit event store (`push_event`) records the request path, with the query redacted, for L7 and reverse-proxy events (`crates/nono-proxy/src/audit.rs:314`, `:355`). Tracing output carries no path (plan 14). |
| `pid = 0` invariant | Test-only check; no runtime guard in `emit_enforcement_receipt`. |
| Remediation code for mint refusals | `ClearStaleLayerResidue` (WR-14); not specific to agent-key refusals. |

### [ASSUMED] ledger

| ID | Assumption | Owner who must confirm | State |
|---|---|---|---|
| A1 | Popeye wire format: paths, `Authorization: Bearer <user key>`, JSON field names, RFC 3339 `expires_at`, DELETE revoke (section 6.5) | popeye owner | `[ASSUMED]`, isolated in `mod wire` |
| A2 | Injected header on gateway/hometown/olive is `Authorization: Bearer <agent key>` | gateway, hometown and olive service owners | `[ASSUMED]`; header constant `INJECT_HEADER` at `session_route.rs:35` |
| A3 | AppContainer child can traverse `%PROGRAMDATA%\nono\receipts` after grants on the per-session directory; ancestors may need an admin grant | nono owner (measure); Liam (O1 run) | `[ASSUMED]`, unmeasured |
| A4 | Create, write, then apply a protected DACL keeps the creating handle writable and blocks fresh writes | nono owner | Measured (`126.1-SPIKE-ACL.md`) |
| A5 | `--detached` agent sessions are refused | nono operator | Implemented; operator confirms |
| A6 | `agent.services.gateway` is required for every agent profile and exempt from the allowlist rule | nono operator, Liam owner (Liam's profile must add it) | Implemented; operator confirms |
| A7 | Directory ACL grants the supervisor create/delete-child for `.end.json` | nono operator | Implemented; operator confirms |
| A8 | `AgentKeyInjection` uses `ConfirmedByEnforcingComponentReport` with its own evidence channel | nono owner | Implemented (`layer_registry.rs:1088`) |
| A9 | After a successful mint, a launch refused later still revokes and writes `.end.json`; `.agent.json` absent | nono operator | Implemented; operator confirms |
| A10 | Refuse an `expires_at` in the past or beyond requested TTL + 60 s | popeye owner | Implemented (`agent_session.rs:54`) |
| A11 | `--purpose` without an agent profile refuses (stricter than spec); agent profile without `--purpose` refuses (spec) | spec owner | Implemented |
| A12 | `AgentId` has the single variant `liam`; unknown `agent_id` refuses | spec owner | Implemented (`receipt.rs:420-438`) |
| A13 | The allowlist check uses the proxy's own matcher (`HostFilter::try_new_strict` + `check_name`) | nono owner | Implemented; wildcard, spelling, lookalike and apex cases tested (plan 04) |
| A14 | OWNER RIGHTS ACE removes the owner's implicit WRITE_DAC | nono owner | Measured; therefore not used |
| - | JSON field names of the `agent` block and the 86400 s TTL cap (section 6.4) | Liam owner (profile), spec owner | `[ASSUMED]` translation |
