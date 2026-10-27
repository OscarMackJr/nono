# Agent-Key Session Contract (nono Phase 126.1)

**Status:** Implemented on Windows; live real-popeye run outstanding (Liam gate 1)
**Phase:** 126.1 - Agent-Key Session Contract (NONO v0.4.1 sections 3-4, v0.4.2 sections 2-3, v0.4.3 sections 3-9)
**Date:** 2026-10-27 (corrected by plan 126.1-98 after plans 126.1-90 through 126.1-97, the round-8 gap closure of the round-7 review; corrected by plan 126.1-88 after plans 126.1-72 through 126.1-87, the round-7 gap closure of the round-6 review; corrected on 2026-10-26 after plans 126.1-54 through 126.1-70, the round-6 gap closure of the round-5 review; earlier corrections on 2026-10-25 after plans 126.1-45 through 126.1-52, on 2026-10-24 after plans 126.1-35 through 126.1-43, after plans 126.1-24 through 126.1-33 and, on 2026-10-23, 126.1-15 through 126.1-21; the first version was 2026-10-22)
**Audience:** the Liam owner (consumer, gate 1) and the spec owner (NONO v0.4.x)
**Verified against:** branch `milestone/v2.13-carryforward-closeout`, commit `7466ad82` (the tree plan 126.1-98 corrects; it contains plans 126.1-90 through 126.1-97, the round-8 gap closure of the round-7 review). Text written by plan 126.1-88 was verified against `a4554a40` (plans 126.1-72 through 126.1-87). Code cites were converted to symbols by plan 126.1-94 against `fbc0312a`, with each named symbol confirmed present at `ff034bda`; plan 126.1-98 re-checked every cited symbol at `7466ad82`. Text written by plan 126.1-71 was verified against `36a51111`, and text written by plan 126.1-53 against `1d83acea`.

Every statement below was checked against the code of the cited symbol or against the named
test. Paths are relative to the repo root. `crates/nono-proxy` is the package `nono-sandbox-proxy`,
`crates/nono-cli` is `nono-sandbox-cli` (binary `nono`, no lib target), `crates/nono` is
`nono-sandbox`. Items marked `[ASSUMED An]` are not confirmed by their owner; see section 8.
Plan numbers such as `126.1-19` refer to the SUMMARY files under
`.planning/phases/126.1-agent-key-session-contract/`; each records the measurement or perturbation
proof behind the claim it is cited for.

**Citations are by symbol only (plan 126.1-94; R7-C-IN-05, R6-C-IN-04).** Code is cited by
the name of a function, constant, type, test or fixture, with its file. `rg -n "fn <name>"` (or the
const, struct or test name) finds the current line. A numeric `file:line` cite is a defect: the test
`contract_has_no_numeric_code_cites` (`crates/nono-cli/tests/contract_cites.rs`) fails on one.

Plan 126.1-88 (round 7) states what plans 126.1-72 through 126.1-87 changed, again BY SYMBOL ONLY, each
claim with the test that proves it and the measurement it rests on (the plan SUMMARY named). It also
replaces the numeric citations in the section-1 rows plan 71 edited (R6-C-IN-04) with symbols. Outcomes
that only the operator's round-7 UAT can show were worded "to be proven by the plan-89 UAT (row ...)";
the sixth UAT run (2026-10-27, `126.1-UAT.md`) measured each of them as stated, and they now read
"proven by the sixth UAT run (2026-10-27)". **The real sink.** `C:\ProgramData\nono\receipts` on the operator host is
Hardened since the operator ran the setup block on it on 2026-10-26 (`126.1-UAT.md` "Operator action
2026-10-26", commit `ae3aca3b`; read-only `real_sink_verdict=Hardened(None)`, re-read by plans 74 to 87).
Every statement below that calls this host's real sink Legacy describes the state BEFORE 2026-10-26 and
says so; round 7 does not change the real sink's descriptor or label, and its sessions do not read
`legacy-sink`.

Plan 126.1-98 (round 8) states what plans 126.1-90 through 126.1-97 changed, by symbol only, from those
plans' SUMMARY measurements. The consumer-visible change is `nono receipt verify` (section 4, section 5):
it exits 0 only on a Hardened sink, 2 on a Legacy one and 1 on a failure, and its sink verdict no longer
depends on who runs it. So **a user-owned sink never verifies Hardened**, for any verifier, its owner
included. The real sink still verifies Hardened, because the setup block's `takeown /A` makes
Administrators its owner. Consumers key on the JSON `sink_hardened` field and the exit code, never on
`verified` alone. The round-8 compatibility notes and residuals are in section 8.

**Structural tests are secondary guards, never proof (R4-A-IN-07).** Several claims below also name a
structural (source-scanning) test: for example `session_key_zeroize_no_format_with_secret`,
`user_key_digest_compare_is_constant_time_structurally`, `forward_path_gate_uses_zeroizing_normalizer`,
`reverse_every_upstream_send_goes_through_helper`, `chain_hold_attached_after_gate_before_resume`,
`agent_sink_production_steps_provision_first`, `agent_hold_job_single_owner` and the `*_discovery*` and
`*_allowlisted` scans. Each one only checks the spelling of the source and can be defeated by a
different spelling. Where a claim is backed by a behavioural or live test, that test is the evidence;
the structural test is a secondary guard that catches the obvious revert. A claim backed ONLY by a
structural test says so.

**The `#[cfg(test)]` classifiers behind those scans (plans 126.1-82 and 126.1-83; R6-C-WR-03,
R6-A-IN-01).** Three classifiers decide which code is production: the CLI's reference
`cfg_test_regions` (used by `production_code`, `production_code_of_any`, `assert_split_is_correct`), the
proxy's reverse.rs stripper (`reverse_close_tests::production_text_of_source`) and the proxy's payload
scan (`classify`). Since round 7 all three:
- are **literal-blind** where it matters: the gated item's shape (block or self-contained) is decided
  over code with string, byte-string, raw-string and char literal CONTENTS blanked (`blank_literals`), so
  `#[cfg(test)] const OPEN: &str = "{";` or a statement-level `assert!(s.contains("{"));` is
  self-contained and no longer swallows the next production item; the kept production text still holds
  literal contents, so the gates see them;
- carry the **sibling-item invariant**: a closed block region that runs past an item at the gated
  item's own indent fails with `swallowed a sibling item` (the CLI records it in
  `ProductionScan::swallowed_siblings` and `assert_no_misclassification` asserts it empty; the proxy
  scanners panic at once). This is a second, independent detector: plan 82's perturbation P1 (braces
  counted over unblanked text) was reported by the sibling invariant, and P2 (sibling recording also
  disabled) by the present-symbol check;
- pass the **shared case table** `crates/nono-cli/src/cfg_test_region_cases.txt` (29 named cases since
  plan 126.1-95, the rule as data, LF only); the proxy tests read it at test time from
  `CARGO_MANIFEST_DIR/../nono-cli/src`.
Building the table also found and fixed a same-line gated item (`#[cfg(test)] fn hook() {}`) that made
the NEXT item the gated one (CLI, plan 82), and both proxy scanners were rebuilt on the CLI's rule
(gated statements and `cfg(all(test, ..))` items are excluded; reverse.rs production text drops
comments). **Round 8 (plan 126.1-95; R7-C-WR-02, R7-A-IN-03).** The table gained five cases:
`closer_with_suffix_statement`, `closer_with_suffix_let`, `closer_with_suffix_match_arm`,
`where_clause_fn` and `where_clause_impl`. The CLI reference (`scan_production`) now closes a gated
block region by brace depth (end-of-line depth at most 0, over `blank_literals` code), so a suffixed
closer (`});`, `};`, `},`) can no longer swallow the production statements after it. The widened indent
closer is kept as a cross-check: a disagreement is recorded in `ProductionScan::closer_disagreements`,
which `assert_no_misclassification` asserts empty. Any code line at a gated block item's own indent is
a swallowed sibling (`is_swallowed_sibling`), statements included, not only item starts; a line whose
code starts with `}` continues the item's block and is not a sibling. Both proxy mirrors close an ITEM
target's brace-less region at `;` only (`GateRegion.item` in reverse.rs, `Region.item` in the payload
scan), so a multi-line `where` clause's `T: Clone,` no longer ends the region and leaks the gated body
into production text. Tests `region_closer_accepts_suffixed_braces_only`,
`depth_and_indent_disagreement_fires`, `swallowed_sibling_recorder_sees_statements`,
`sibling_item_invariant_fires`, `payload_scan_passes_case_table`, `production_text_of_passes_case_table`;
perturbations P1 to P3b of plan 95 each went RED. `agent_hold_job_single_owner` scans every `.rs` file
under `crates/nono-cli/src` since plan 126.1-97 (146 files measured, floor 136) and runs the invariant
on each (`hold_scan_file`; `agent_hold_job_scan_catches_swallow`); three files that make
`production_code_of_any` panic are scanned as raw text instead (`RAW_SCANNED`, section 1). **Limits:**
the CLI does not handle a MULTI-line attribute whose last line also carries the item (`))] fn x() {}`;
rustfmt never produces it; the proxy scanners do handle it); a proxy STATEMENT region (not an item)
closes at `;` or `,`, so a gated multi-line statement whose first line balances without `;` closes early
and leaks its continuation into production text (the over-inclusive, safe direction); the line lexers
carry no string state through a block comment (the `/* " */` shape the sibling fixture uses), and the
CLI scanner carries no string state across a trailing `\` continuation, so a `/*` inside a continued
string literal reads as an unterminated comment and `production_code_of_any` panics (deferred item 42,
fail-closed through `RAW_SCANNED`). **Packaged crates:** `compare_forms_parity`
(`crates/nono-proxy/tests/`) and the two proxy case-table tests read sibling-directory files at test time,
so in a packaged proxy crate (`cargo package`) without the sibling they FAIL loudly, naming the path, by
design (`case_table_missing_fails_loudly`, `payload_case_table_missing_fails_loudly`); the release graph
is unaffected (`scripts/check-release-graph.sh` exit 0).

---

## 1. What nono does per session

Command: `nono run --profile <agent profile> --purpose <purpose> -- <agent command>`
(`--purpose` is on `RunArgs`, `crates/nono-cli/src/cli.rs`). Windows only. The valid `--purpose`
values are exactly `servicing`, `origination`, `collections`, `analytics`, `marketing`,
`compliance-review` and `internal-support` (`PurposeId`, `crates/nono/src/receipt.rs`); the
match is exact and lowercase, so a wrong case or surrounding whitespace is refused (section 5).

`prepare_agent_launch` (`crates/nono-cli/src/exec_strategy_windows/agent_session.rs`) runs these
steps in this order; no child process exists during any of them:

1. **Validate.** The profile `agent` block (`validate_agent_config`, `crates/nono-cli/src/profile/agent.rs`)
   and every `inject_on` FQDN, **including `gateway` when it is in `inject_on`**, against the final
   proxy allowlist (`validate_inject_allowlist`, `profile/agent.rs`, using the proxy's own
   `HostFilter` matcher). An empty allowlist is refused first, then any allow-all entry (a bare `*`;
   classifier `nono::net_filter::allow_entry_is_allow_all`, `crates/nono/src/net_filter.rs`;
   plan 126.1-26), and a malformed entry is an error, never "not allow-all" (section 3 (c) 3 and
   section 5). Before anything is minted both launch sites (`prepare_run_launch_plan`, `launch_runtime.rs`, and
   `run_sandbox`, `command_runtime.rs`, the real launch and `--dry-run`) also run
   `validate_agent_profile_location` (where the profile file may live, section 6.4) and
   `refuse_user_key_reuse` (section 2, plan 126.1-27). The agent block is honoured only from a local
   user profile, and only from the top level of the one file named (section 6.4). The file must also be
   self-contained: no `extends`, session hook, `hooks`, `packs`, dynamic token or non-built-in
   environment template. That is refused when the file is parsed, before anything else runs
   (`validate_agent_profile_self_contained`, `crates/nono-cli/src/profile/mod.rs`; section 6.4).
2. **Create the per-session directory** `%PROGRAMDATA%\nono\receipts\<sid>\`. The sink directory is
   provisioned first (`provision_then_create`, test `agent_sink_provisioned_before_session_dir`, plan
   126.1-20), so the first session on a fresh host works. Since plan 126.1-46 that provisioning step is
   `ensure_hardened_sink` (`crates/nono-cli/src/agent_session_files.rs`, called from
   `ProductionSteps::create_session_dir`, `agent_session.rs`): a missing sink is created in the
   hardened shape by the writer itself; an EXISTING sink is classified first and, if it is not hardened
   (legacy shape, unreadable descriptor, not a directory), the agent session is refused before the mint
   with no descriptor write at all (no DENY ACE, no label). **Since plan 126.1-57 (R5-B-IN-04) this
   holds on the race path too:** a missing sink is created by `create_missing_sink` alone (never by the
   legacy-tolerant `ensure_sink_guarded`); `ERROR_ALREADY_EXISTS` from a concurrent creator falls
   through to the full verdict (`held_sink_verdict_unhinted`), so another process's directory is
   classified, never adopted or guarded (test `agent_missing_sink_race_no_descriptor_write`: the
   planted directory's SDDL and labels are unchanged, no label written; perturbation P5 of plan 57
   wrote a Low label and failed it). The session directory is then created while the sink is held
   (`SessionDir::create_in_with_hook` opens the sink with `nono::open_directory_holding` first and takes
   the canonical sink from that handle's final path; test `session_dir_create_holds_sink`). The
   receipt-sink model is in the paragraph
   "The receipt sink and the child" below and in section 6.4 "Receipt sink"; the refusal text is in
   section 5. The directory is created atomically with a
   protected DACL (`SessionDir::create_in`, `crates/nono-cli/src/agent_session_files.rs`, core
   primitive `create_dir_with_protected_dacl`, `crates/nono/src/sandbox/windows.rs`); a pre-existing
   directory or junction is refused, and so is a directory that is not empty right after creation
   (`protected_dacl_create_dir_refuses_existing`).
3. **Mint.** Load the user key from the profile's credential URI into `Zeroizing` memory
   (`load_user_key`, `agent_session.rs`; only `env://` is accepted, section 6.4), derive the
   exchange base URL `https://<agent.services.gateway>` or take the HKLM override
   `HKLM\SOFTWARE\Policies\nono\AgentKeyExchangeUrl` (`exchange_base_url`, `agent_session.rs`;
   `MachineEgressPolicy::agent_key_exchange_url`, `crates/nono/src/machine_policy.rs`), and make exactly one exchange call
   (`AgentKeyClient::mint`, `crates/nono-proxy/src/agent_key.rs`: single attempt, no retry, no
   cache, redirects refused, 10 s timeout `DEFAULT_MINT_TIMEOUT`, 64 KiB response cap `MAX_RESPONSE_BYTES`, both `agent_key.rs`).
   The response is refused unless `principal_type == "agent"`, `agent_id` and `purpose` equal the
   request, and `on_behalf_of` is non-empty, is not the agent id (ASCII case-insensitive), and is not
   `agent` or `agent` followed by any non-alphanumeric byte after trimming and lower-casing
   (`check_response`, `agent_key.rs`; tests `agent_key_obo_refuses_agent_shapes`,
   `agent_key_obo_accepts_user_principals`); `key_id` must parse as a lowercase canonical UUID and
   `expires_at` must be RFC 3339, after now and no later than now + TTL + 60 s
   (`validate_minted`, `agent_session.rs`, `EXPIRY_SLACK_SECS`) [ASSUMED A10]. The mint
   response body, the deserialized key and the Authorization value are held in zeroizing buffers
   (tests `agent_key_zeroize_*`); the `HeaderValue` copy inside hyper cannot be zeroized from this
   crate and is an accepted residual (module doc of `agent_key.rs`). On a refusal after popeye already
   minted a key, nono revokes that key best effort before returning the error. A SHA-256 digest of the
   user key is taken once, before the key moves into the client (`UserKeyDigest`,
   `mint_agent_session`, `agent_session.rs`; plan 126.1-28); it is kept in a `Zeroizing`
   buffer with a redacted `Debug` and is what the child-environment and proxy value checks compare
   against (section 2). The proxy's comparison is constant time (`token::constant_time_eq` in
   `CredentialStore::any_loaded_credential_has_digest`, `credential.rs`; tests
   `user_key_digest_constant_time` and the secondary structural guard
   `user_key_digest_compare_is_constant_time_structurally` (property-keyed since plan 126.1-50, R4-A-IN-07), which exists because a behavioural test
   cannot observe timing). Since plan 126.1-52 (R4-B-IN-01) the supervisor's own comparison of a
   child-environment value is constant time too: `UserKeyDigest::matches` (`agent_session.rs`)
   hashes the candidate into a `Zeroizing` buffer and compares with
   `nono_proxy::token::constant_time_eq` (test `user_key_digest_matches_constant_time`: behaviour
   rows, plus a secondary structural half that rejects `==`, `!=`, `.eq(`, `.ne(`, `.cmp(`,
   `.partial_cmp(`, `.all(` and `.zip(` in any spacing; since plan 126.1-65, R5-A-IN-03, twelve forms:
also `::eq(`, `.starts_with(`, `.iter().position(` and `matches!(`; since plan 126.1-81, R6-A-IN-03, sixteen
forms: also `::cmp(`, `::partial_cmp(`, `.ends_with(`, `.contains(` and a bare `.position(` (replacing
`.iter().position(`), the same list as the proxy's `short_circuit_compare_forms`, kept equal on every platform by
the proxy integration test `compare_forms_parity`; ordering operators (`<`, `>`, `<=`, `>=`) between digests are
a stated spelling-guard residual, T-126.1-314 accepted: they cannot be told apart lexically from the bodies'
legitimate loop and length comparisons, so the behaviour rows are primary). On success the console control handler and the panic hook are installed
   (`install_ctrl_handler`, `agent_session.rs`).
4. **Arm the revoke guard** with the session directory (`attach_session`, `agent_session.rs`). From
   here every early return drops the guard, which revokes, writes a `Refused` receipt if none exists
   yet (section 4), and writes `.end.json`.
5. **Start the proxy** with one injecting reverse route per `inject_on` service
   (`start_proxy_runtime_with_session`, `crates/nono-cli/src/proxy_runtime.rs`;
   `start_with_session_routes`, `crates/nono-proxy/src/session_route.rs`). The session proxy
   refuses an empty, allow-all or malformed allowlist (`validate_session_allowlist`,
   `session_route.rs`, called first in `start_with_session_routes`) and always runs a strict host filter (test
   `session_reach_session_proxy_forces_strict`). After the credential store is loaded and before the
   session key is installed or the accept loop starts, it refuses to start when any static route
   credential equals the user key (`refuse_user_key_credentials`, `session_route.rs`, called from
   `start_inner`, `server.rs`; section 2).
6. **Build the child env and context** from the proxy's actual bound port, and record how many
   session routes were actually installed (`ProxyHandle::session_route_count`,
   `crates/nono-proxy/src/server.rs`).

**Token arm.** An agent child runs only on the `WriteRestricted` token arm. `resolve_spawn_arm`
(`crates/nono-cli/src/exec_strategy_windows/launch.rs`), the only production caller of
`select_windows_token_arm`, refuses every arm not in `AGENT_SESSION_MEASURED_ARMS`
(`launch.rs`, currently `[WriteRestricted]`, `arm_is_measured_for_agent` has no wildcard arm)
before any token or process exists, so `AppContainer`, `BrokerLaunch`, `BrokerLaunchNoPty` and `Null`
are refused for agent sessions (tests `agent_arm_*`, plan 126.1-18). Only the `WriteRestricted` arm
has been measured (section 6.2, section 7).

**Low-IL arms run only beside a Hardened receipt sink, for every session (plan 126.1-76; operator
decision W6; R6-B-CR-01).** The two arms whose child is a Low-IL token carrying the user's SIDs,
`BrokerLaunch` (the PTY broker arm) and `LowIlPrimary`, are refused unless the held sink verdict is
`Hardened`. This is fail-closed and ignores `RequireReceipts`: a Legacy verdict of ANY reason, a sink that
cannot be classified and a sink path that cannot be resolved all refuse. The decision is
`low_il_arm_requires_hardened_sink` (`launch.rs`), one exhaustive `match` over `WindowsTokenArm` with no
wildcard; `WriteRestricted` (the restricting SID's second pass gates every write; plan 75 measured every
attempt denied), `BrokerLaunchNoPty` (an AppContainer whose package SID is absent from the sink DACL;
plan 75 measured every attempt denied) and `Null` (the caller's own token, no Low-IL child) need no
Hardened sink. `finish_spawned_child` runs it immediately BEFORE `apply_startup_attestation_gate`, with
the real resolver `resolve_sink_dir` and `held_sink_verdict_of`, mapped to `PostSpawnStage::Gate`, so the
suspended child is refused through `refuse_spawned_child` before resume and before any receipt is
written. The refusal is `LayerAttestationFailed { layer: EnforcementReceiptEmitter }` with the reason,
verbatim, `this launch runs a Low-IL child with the user's SIDs (<Arm>); it requires a Hardened receipt
sink, and the sink <path> is in the legacy shape (<LegacyReason text>) (fail-secure: not started).` (or
`... is not classifiable (<error>) ...`), followed by `SINK_HINT_POINTER` and the sink setup block
(`low_il_arm_sink_remedy`, rendered by the shared `receipt_sink::push_setup_block`) and
`REMEDY_TERMINATOR`; an unresolvable sink gives `... and the receipt sink could not be resolved (<error>)
(fail-secure: not started).` with no block. A non-agent session refused at this Gate-stage step gets NO
corrective `Refused` record (`post_spawn_refusal_owed` is false for the Gate stage); the refusal is the
error returned to the operator. No agent session reaches it (`AGENT_SESSION_MEASURED_ARMS` =
`[WriteRestricted]`). Tests `low_il_arm_seam` (both arms: Hardened Ok; Descriptor, ForeignOwner,
UntrustedAncestor and Label refused; read error and unresolvable refused; the other three arms call
neither closure), `low_il_arm_refusal_ignores_require_receipts`, secondary structural guard
`low_il_arm_step_precedes_gate`; perturbations P1 and P2 of plan 76. **Broker pre-resume mirror:** the
broker decides from its held verdict BEFORE the `Ran` write (`broker_record_and_resume`, `PtyDecision`,
`broker_pty_decision`, `broker_pty_sink_hardened` / `broker_sink_dir_hardened`, `false` on every
resolution or read error). On a sink that is not Hardened it writes ONE `Refused` broker record, never
`Ran`, terminates the suspended child and returns `Err` with `PTY_SINK_NOT_HARDENED` (`the PTY arm's
Low-IL child requires a Hardened receipt sink; the broker's sink is not Hardened or could not be
classified`), so no `Ran` record exists for a child that never ran; on a Hardened sink the `Ran` write and
its hold are unchanged; the AppContainer arm never reads the sink (tests `broker_pty_refuses_before_ran`,
which drives the real `broker_emit_receipt_into` on a Legacy `%TEMP%` sink and sees exactly one `Refused`
record and `["terminate"]`, and `broker_pty_sink_hardened_false_on_errors`; perturbation P4 of plan 76:
write-then-refuse left `[Ran, Refused]`). Measured read-only on this host (plan 76,
`low_il_arm_real_sink_readonly`): `low_il_arm_real_sink arm=BrokerLaunch sink=C:\ProgramData\nono\receipts verdict=Ok(SinkVerdict { shape: Hardened, reason: None }) decision_ok=true`,
and the same for `LowIlPrimary`; the Hardened real sink runs both arms.

**Detached shapes.** `--detached`, the internal supervisor flag and the presence of
`NONO_DETACHED_LAUNCH` (any value) are all refused for an agent session, in `nono run` at both
resolution sites (`resolve_run_agent_launch`, `profile/agent.rs`) and in the foreground
before `run_detached_launch` spawns anything (`detach_preflight`,
`crates/nono-cli/src/app_runtime.rs`; tests `agent_detached_*`, plan 126.1-18). A profile that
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
(`write_agent_projections`, `launch.rs`, order: grants, receipt, agent, `seal`,
`verify_record_dacls`, `hold_records`). Any failure there appends a corrective `Refused` chain record,
deletes `.agent.json`, rewrites `.receipt.json` as `Refused` (`reconcile_agent_projections`,
`launch.rs`), and the suspended child is terminated. For an agent session a failed chain write
is itself a refusal, whatever `RequireReceipts` says (section 4).

**Every refusal after the process exists is one record with the real pid (R2-B-WR-02, plan
126.1-30).** The post-`CreateProcess` steps (job assignment, resource limits, attestation gate, the
chain-file hold `ChainHold` (plan 126.1-52; R5-C-IN-05), record hold hand-off, `ResumeThread`; the
stages of `PostSpawnStage`: `Containment`, `Limits`, `Gate`, `ChainHold`, `HoldMissing`, `Resume`) run
in `finish_spawned_child`, which returns
`Err((stage, error))` and never emits or terminates by itself. The single `Err` arm,
`refuse_spawned_child` (`launch.rs`), records the child's real pid on the session (plan
126.1-41), releases the containment hold (the one release that precedes the terminate; see the
lifetime paragraph below), chains one corrective `Refused` record carrying the child's real `pid`
and `token_arm` (`emit_post_spawn_refusal_in`), and terminates the suspended process. `post_spawn_refusal_owed` says an agent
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
(broken sink), the "chained" flag stays unset and `reconcile_agent_projections` (`launch.rs`)
removes `.receipt.json`, so the `Ran` projection written before the failure does not outlive the
refusal (`.agent.json` is deleted too). `refuse_spawned_child` and `emit_pre_gate_refusal_receipt_in`
(`launch.rs`) store the child's real pid on the session (`post_spawn_pid`, an `Arc<AtomicU32>`
shared by the revoke context and `AgentSessionContext`). The revoke guard's fallback emitter, which
runs at finish when the directory has no receipt and no `Refused` record was chained, then writes a
`Refused` record that carries that real pid, with null process and job handles (every live census
row `Unconfirmed`) and no `token_arm`; it is no longer a pid-0 "never spawned" record. **If the sink
is still down when the session finishes, that write fails as well:** the chain's last record is then
the earlier `Ran` record, which is false (the child was terminated before it ran); `.end.json` is
written; neither `.receipt.json` nor `.agent.json` exists (section 4 table). Tests:
`agent_refusal_no_stale_ran_projection`, `agent_refusal_fallback_carries_real_pid`,
`agent_refusal_fallback_sink_still_down`, `agent_refusal_guard_passes_post_spawn_pid`, and the
secondary discovery guard `agent_refusal_truth_exit_discovery` (which now also asserts that
`refuse_spawned_child` records the pid before it emits anything). **A projection that cannot be
rewritten or removed at once (plan 126.1-52, R4-B-WR-04)** no longer outlives the refusal silently:
`reconcile_agent_projections` (`launch.rs`) falls through from a failed rewrite, and from the
no-bytes arm, to a bounded removal (`remove_stale_projection_bounded`, `launch.rs`: 5 attempts 50 ms
apart); a projection that survives is flagged `projection_stale`, one fixed `nono_security` warning is
logged, and the revoke guard retries the removal at finish without chaining a second `Refused` record.
Since plan 126.1-66 (R5-C-WR-01, R5-C-IN-02) `.agent.json` goes through the same bounded removal, flag,
warning and finish retry (it used to get one `remove_file` and a non-security warning), and a
`Refused` projection is written into the freed name whenever the bounded removal of a held
`.receipt.json` wins, at reconcile or, from bytes stored on the session, by the guard at finish. The
validity rule, the table of held-file outcomes and the held-past-finish residual are in section 4.

**The receipt sink and the child (D-08, as measured; R4-B-CR-01, plans 126.1-45, 126.1-46, 126.1-47,
126.1-52; rewritten by plan 126.1-71 for plans 126.1-54 to 126.1-61 and 126.1-67, R5-B-CR-01,
R5-B-WR-02, R5-B-IN-01, R5-B-IN-02).** The earlier statement that "a confined child cannot create,
overwrite or delete entries in the sink" held on every sink only for create and overwrite. What is true
now depends on the sink's verdict, and round 5 showed that the verdict itself was read from the wrong
object (R5-B-CR-01: a junction sink, a foreign capped owner, or a user-owned `<ProgramData>\nono` all
classified Hardened). Since round 6 the verdict is read from the actual object over the whole chain:

- **Where the verdict comes from (plans 126.1-54, -55, -56, -57).** Production reads it only through
  `held_sink_verdict` (`receipt_sink.rs`; the read-then-drop `sink_verdict` is `cfg(test)` only), which
  runs `sink_verdict_with` in this order: the path must be absolute and is brought to its long form with
  `nono::long_path_name` (an 8.3 spelling such as `C:\PROGRA~3` or a CI runner's `RUNNER~1` would
  otherwise make the walk fail closed; test `sink_verdict_accepts_8dot3_spelling`); the sink is opened
  with `nono::open_directory_holding` (`FILE_LIST_DIRECTORY | READ_CONTROL | SYNCHRONIZE`, share
  `FILE_SHARE_READ | FILE_SHARE_WRITE`, no `FILE_SHARE_DELETE`; `FILE_FLAG_OPEN_REPARSE_POINT`, so a
  junction or symbolic link at the sink is `Err` "... is a reparse point (junction or symbolic link);
  refusing to follow it", and a non-directory is `Err`); the owner and DACL
  (`nono::owner_dacl_sddl_of_file`) and EVERY mandatory-label ACE (`nono::mandatory_label_aces_of_file`,
  which fails closed on any malformed ACE) are read through that handle; the leaf rule
  `classify_sink_sddl` runs; then `nono::walk_ancestors_no_follow` opens every ancestor top-down with the
  non-holding `nono::open_directory_no_follow_read`, so a junction at ANY component is `Err`, and
  compares each ancestor's final path with the walked path by component (an ancestor that "resolves
  elsewhere" is `Err`); `check_sink_final_path` requires the sink handle's final path to equal the
  walked parent joined with the sink's name; `hold_walked_parent` opens the parent with the holding open
  and checks its final path too; and every ancestor must pass the ONE Ancestor rule
  `classify_ancestor_sddl` (trusted owner SYSTEM, Administrators or TrustedInstaller; no missing or
  NULL DACL; only allow and deny ACEs; no other trustee may hold any right in `REACL_OR_DELETE_CLASS` =
  `FILE_DELETE_CHILD | DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_WRITE | GENERIC_ALL`). The agent
  profile's Ancestor role delegates to that same function (test `ancestor_rule_single_implementation`).
  A Legacy leaf keeps its own reason; otherwise the first failing ancestor top-down makes the sink
  `Legacy(UntrustedAncestor(<ancestor>))`. Tests: `sink_verdict_junction_is_err`,
  `sink_verdict_ancestor_junction_is_err`, `sink_verdict_untrusted_ancestor_is_legacy`,
  `sink_verdict_reads_by_handle` (secondary structural guard), `sink_rule_rows_ancestor` (17 `ancestor`
  rows in `crates/nono-cli/src/sink_rule_rows.txt`). The premises the opens rely on were measured live,
  non-elevated, by plan 126.1-54 (`cargo test -p nono-sandbox --lib -- premise_probe_ --ignored`):
  `premise_probe junction std_metadata_is_dir=true holding_refused=true read_only_refused=true`;
  `premise_probe held_dir holding_child_rename_denied=true holding_child_delete_denied=true read_only_child_rename_denied=false holding_parent_rename_denied=true`;
  `premise_probe walk_junction walk_intermediate_junction_refused=true`;
  `premise_probe retained_write_dac fresh_write_dac_denied=true retained_handle_reacl_succeeded=true`;
  `premise_probe inherited_low_label file_label_inherited=true rid=0x1000 flags=0x10`.
- **The owner rule (plan 126.1-55, R5-B-CR-01 fix 2; operator default "current user only").** A sink is
  Hardened only if its owner is SYSTEM, Administrators or TrustedInstaller, or the owner's implicit
  rights are capped by an OWNER RIGHTS ACE AND the owner is the CURRENT user. A capped sink owned by any
  other user is `Legacy(ForeignOwner)` (row "capped sink owned by another user" of the rule table;
  test `foreign_capped_owner_is_legacy`). Consequence: a sink the writer creates itself (owner = the
  creating user, capped) passes the LEAF rule for its creator only; another user's sessions classify it
  `Legacy(ForeignOwner)`, so their agent sessions refuse it until an administrator brings it to the
  administrator-built form (section 6.4 "Receipt sink"). **Corrected (R6-B-WR-01, plan 126.1-88):** the
  earlier "Hardened for its creator" holds only when the PARENT is already trusted. When the writer also
  creates the parent in the same call (a fresh host with no `C:\ProgramData\nono`), the parent is owned by
  the writing user, so the sink is `Legacy(UntrustedAncestor(<first user-owned ancestor>))` for its
  creator too (measured, plan 75 `fresh_host_sink_unseamed`:
  `fresh_host_unseamed verdict=SinkVerdict { shape: Legacy, reason: UntrustedAncestor("C:\\Users\\OMack") } receipt_written=true descriptor_unchanged=true`,
  on a `%TEMP%` tree); non-agent sessions write there unguarded (the plan-75 decision, below). An owner
  rendered as an SDDL alias outside the eight mapped ones (for example `LA`) never equals the current
  user's full SID, so such a capped sink is Legacy (fail-closed). **Owner change (R6-B-IN-01,
  R6-C-IN-05; the operator's fifth-run finding):** changing an object's owner makes its explicit OWNER
  RIGHTS ACE inherit-only (`IO`), which disables the cap. A writer-created capped sink whose owner is later
  changed (for example `takeown` alone) therefore reads `Legacy(Descriptor)`: fail-secure. Two rows of
  `sink_rule_rows.txt` pin it (current-user owner and BA owner, each with `(A;IO;0x1200a9;;;OW)`; plan 73,
  perturbation P3 showed the BA row catches a regression to "skip inherit-only ACEs"). The setup block
  sets the owner (`takeown`) BEFORE it sets the DACL, and so does the round-7 UAT's fixture block R7-B
  (plan 87 asserts `setowner line 7, first DACL line 8`).
- **The label rule (plan 126.1-55, R5-B-IN-01; widened by plan 126.1-73, R6-B-WR-03).** Every label ACE
  is classified, whatever its flags (effective, inheritable or inherit-only): each must be at least Medium
  AND carry `NO_WRITE_UP` (`labels_hardened`, broker `mirror_labels_hardened`, the same one-line rule), or
  the sink is `Legacy(Label)`. Premise 4 above is why the flags do not matter: a protected-DACL chain file
  created in the sink inherits an inheritable label as an EFFECTIVE label, so an inheritable Medium label
  without `NO_WRITE_UP` (`2000:0:b`) would have reached every chain file without the integrity barrier.
  **Withdrawn (R6-B-WR-03):** the plan-71 wording "any label below Medium, inherit-only or not, and any
  effective label without `NO_WRITE_UP`", which exempted inheritable Medium labels without
  `NO_WRITE_UP`. Rows `2000:1:b` Hardened, `2000:0:b` and `2000:0:8` `Legacy | Label` (plan 73,
  perturbations P1 and P2 fail each mirror alone).
- **Aliases.** Trustees are normalized before every compare (`alias_to_sid`: `SY`, `BA`, `BU`, `OW`,
  `WD`, `AU`, `IU`, `CO`; test `alias_normalization_complete`). The rule is data: 34 `sink`, 17
  `ancestor`, 16 `broad` and 9 `guard` rows in `sink_rule_rows.txt` (plans 73 and 75), read by
  `sink_rule_rows_cli` / `guard_rows_cli` and, through `include_str!`, by the broker's
  `broker_sink_rule_rows` / `broker_guard_rows`; both readers refuse an unknown row kind
  (`KNOWN_KINDS` = 4).
- **The verdict's reason** is a `LegacyReason` with one fixed text per variant: `Descriptor` "its owner
  or DACL is not in the hardened shape"; `ForeignOwner` "it is capped by OWNER RIGHTS but owned by a
  user other than the current user"; `Label` "it carries a mandatory label below Medium, or any label
  without NO_WRITE_UP (effective or inheritable)" (since plan 126.1-73; broker `MIRROR_REASON_LABEL`);
  `UntrustedAncestor` "its ancestor `<path>` is not owned by SYSTEM, Administrators or TrustedInstaller,
  or lets another principal re-ACL, re-own, rename or delete it".
- **Holds across every write (plan 126.1-57, R5-B-CR-01 fix 1).** The verdict returns a `HeldVerdict`
  whose `HeldSink` keeps the holding handles on the sink AND its parent. Every write into the sink
  happens while they are held: the phase-118 DENY ACE and (since plan 126.1-74) the Medium `NO_WRITE_UP` label in `ensure_sink_guarded` (holds for the
  call), every chain-file create, resume and append of a `ReceiptWriter` (holds for the writer's whole
  life; `ReceiptWriter::new` re-reads the verdict through its own holds and refuses the broad grant,
  so a sink swapped between the guard and the writer is classified again), the revoke in
  `SinkSidGuard::drop` (DACL read through the held handle, revoke while held) and the session-directory
  create. Ancestors above the parent are walked, not held: premise 2c above shows that holding the child
  already pins the parent's name. Test `writer_holds_sink_and_parent` (perturbation P1 of plan 57: with
  the non-holding open the rename succeeded). **The create of a missing sink holds its parent no-follow
  (plan 126.1-74, R6-B-IN-04):** `create_missing_sink` (and the broker's `broker_create_missing_sink`)
  runs `create_dir_all(parent)`, brings the parent to its absolute long form, opens it with
  `open_directory_holding`, requires `final_path_of_handle` to equal that long form by component, and
  keeps it held across the hardened create. A junction at the parent, or a link above it, is refused
  BEFORE the sink is created through it, with `receipt_sink: the sink's parent is a link or resolves
  elsewhere (<detail>): <CreateFailed hint>` (tests `create_missing_sink_refuses_parent_junction`,
  `create_missing_sink_refuses_junction_above_parent`, `create_missing_sink_parent_control`,
  `broker_create_missing_sink_refuses_parent_junction`; perturbations P4 and P5 of plan 74 created the
  sink through the junction). Residual: `create_dir_all` can still create a missing parent THROUGH a link
  above it before the check refuses the sink (the side effect R6-B-IN-04 describes, without the sink).
- **Hardened** (the shape is defined in section 6.4 "Receipt sink"): every chain file is created
  atomically with its own protected DACL (`create_file_with_protected_dacl`; entries
  `chain_file_entries`: SYSTEM full, Administrators full, the writing user read + append `0x0012008D`,
  OWNER RIGHTS read) and reopened for append only (`ReceiptWriter::new` refuses to resume a segment of
  any other owner or DACL shape, checked through the same handle its tail is read from; `write_receipt`
  opens with `FILE_APPEND_DATA | SYNCHRONIZE` and never `create`). The writer performs NO descriptor
  write on a hardened sink: no per-session DENY ACE and no Low label (`ensure_sink_guarded`). Why none
  is needed: the hardened predicate admits no allow ACE for the child's restricting session SID (or an
  AppContainer package SID), so the restricted pass already denies the child every write-class right on
  the sink; the DENY ACE was the only reason the writer needed WRITE_DAC; and a Low label without
  NO_WRITE_UP would remove the implicit Medium NO_WRITE_UP an unlabelled directory has. `SinkSidGuard`'s
  drop reads the DACL first and revokes only an ACE for its SID that exists, so on a hardened sink it
  writes nothing either. Measured (plan 126.1-46, re-run unchanged by plans 56, 57 and 70, live
  `sink_acl_probe_live_child`, a real `WriteRestricted` `cmd.exe` in three children with a positive
  control per attempt, non-elevated): every one of the 15 child rows is denied on the writer-created
  shape, verbatim
  `sink_acl_probe shape=hardened_ow own_append_denied=true own_overwrite_denied=true own_delete_denied=true own_rename_denied=true own_write_dac_denied=true own_write_owner_denied=true foreign_append_denied=true foreign_overwrite_denied=true foreign_delete_denied=true foreign_rename_denied=true foreign_write_dac_denied=true foreign_write_owner_denied=true sink_write_dac_denied=true sink_write_owner_denied=true sink_create_denied=true other_user_file_mask=0x00000000 other_user_sink_mask=0x001200af child_exits=[0, 0, 0]`.
  Another local user (Authz evaluation, `sink_acl_probe_other_user_shapes`, run on every test pass) gets
  0x0 on chain files and only the Users mask `0x001200af` on the sink (no WRITE_DAC, WRITE_OWNER, DELETE
  or FILE_DELETE_CHILD). **Withdrawn (R5-B-CR-01):** the earlier unqualified sentence "no non-trusted
  principal holds WRITE_DAC, WRITE_OWNER, DELETE or FILE_DELETE_CHILD on a hardened sink". It is true of
  the DACL (asserted at compile time) and, since round 6, of the whole chain (Ancestor rule), but a
  handle opened BEFORE the sink reached the hardened shape keeps the access it was granted (premise 3:
  `retained_handle_reacl_succeeded=true`); no DACL change can revoke it. The residuals are in section 8
  ("retained handles").
- **Legacy** (every sink provisioned before plan 126.1-45; this host's real
  `C:\ProgramData\nono\receipts` printed `real_sink_verdict=Legacy(Descriptor)` BEFORE 2026-10-26 and
  `real_sink_verdict=Hardened(None)` since the operator's migration, `ae3aca3b`). The chain files written
  since plan 126.1-45 are still protected. **The guard (round 7).** On a Legacy sink the phase-118
  per-session DENY ACE still applies, but since plan 126.1-74 (R6-B-CR-01) the guard's label is the
  Medium `NO_WRITE_UP` label, `try_set_mandatory_label_at(sink, MandatoryLevel::Medium,
  LEGACY_SINK_LABEL_MASK)` (the explicit form of an unlabelled directory's implicit label; it REPLACES a
  Low label left by an older nono, so every write re-guards such a sink), read back through the HELD sink
  handle (`HeldSink::labels`): the guard returns `Err` unless a label is present and every label passes
  `labels_hardened` (`... the label did not read back as Medium NO_WRITE_UP (read [...])`). The broker
  mirror does the same (`MIRROR_LEGACY_SINK_LABEL_MASK`, `BrokerHeldSink::labels`). **Withdrawn
  (R6-B-CR-01):** the phase-118 Low `NO_READ_UP | NO_EXECUTE_UP` label. It removed the implicit Medium
  `NO_WRITE_UP` and so admitted a Low-IL CREATOR. Measured live on this host (plan 74,
  `broker_legacy_guard_low_il_probe`, `legacy_real` shape, the PTY arm's real Low-IL token, non-elevated),
  verbatim:
  `legacy_guard_low_il_probe control_create=succeeded control_planted_label_rid=0x1000 control_rename_denied=false control_delete=succeeded test_create_denied=true test_rename_denied=true test_delete_denied=true test_label_rid=0x2000 test_label_mask=0x1 test_guard_ok=true child_exits=[[0, 0, 0], [1, 1, 0]]`.
  Under the old label (positive control) the Low-IL child created `planted.jsonl` (its label read back
  Low, `0x1000`) and renamed and deleted an unheld segment; under the Medium `NO_WRITE_UP` guard its
  create, rename AND delete of an unheld segment were all denied (the delete measured, not asserted:
  plan-check W1). Perturbation P2 of plan 74: a Low label even WITH `NO_WRITE_UP` let the same child do
  all three. Tests `legacy_guard_writes_medium_no_write_up`, `legacy_guard_replaces_low_label`,
  `legacy_guard_read_back_fails_closed`, `broker_legacy_guard_writes_medium`. The Medium label is depth
  for the arms that still run on a Legacy sink (WriteRestricted and AppContainer); the Low-IL arms are
  refused there (W6, above). **No write where it adds nothing (plan 126.1-75, R6-B-WR-01, the measured W13
  decision):** on a `Legacy(ForeignOwner)` or `Legacy(UntrustedAncestor)` sink whose labels pass the label
  rule, the guard makes NO descriptor write (no DENY ACE, no label) and the writer writes the receipt,
  with a warning (`legacy_guard_action`: `ForeignOwner | UntrustedAncestor(_)` give `Unguarded` iff
  `labels_hardened(labels)`, every other case `Guard`; exhaustive, no wildcard; 9 `guard` rows; broker
  `broker_legacy_guard_action`). Those shapes are the capped sinks a non-elevated writer CANNOT re-ACL,
  where the old guard always failed and wrote no receipt (R6-B-WR-01). The decision rests on plan 75's
  live probes of that exact shape with real confined children, each attempt (create in the sink, append
  to and delete a chain file, write the sink DACL, rename the sink through its user-owned parent) in its
  own child with a positive control, verbatim:
  `unguarded_probe arm=WriteRestricted create_denied=true append_denied=true delete_denied=true sink_rename_denied=true write_dac_denied=true control_create=true owner_rename_control=succeeded child_exit=[0, 0, 0, 0, 5, 1]`
  and
  `unguarded_probe arm=appcontainer create_denied=true append_denied=true delete_denied=true sink_rename_denied=true write_dac_denied=true control_create=true owner_rename_control=succeeded child_exit=[0, 1, 1, 1, 5, 1]`.
  Every value is denied, so the skip was kept, not narrowed. (A Low-IL row was also denied but carries a
  measured `%TEMP%`-inherited-DACL caveat and does not enter the decision; the Low-IL arms are refused on
  such a sink anyway.) What remains on an unguarded sink: whoever owns the sink or controls an ancestor of
  it can rename or delete its records (the owner-rename control succeeded). **The `Unguarded` decision is
  a time-of-check premise (plan 126.1-90, R7-B-IN-01).** The sink was judged to deny every confined child
  only when nono read its descriptor. `ForeignOwner` is Legacy precisely because its owner may hold a
  WRITE_DAC handle from before the OWNER RIGHTS cap (plan 54 premise 3), so that owner can add an allow
  ACE afterwards, and `Unguarded` writes no per-session DENY ACE that would override it. The
  `legacy_guard_action` doc, the `receipt_sink.rs` module doc and `LEGACY_UNGUARDED_CONSEQUENCE` (so
  the LegacyUnguarded hint, section 5, and the broker's `MIRROR_LEGACY_UNGUARDED_CONSEQUENCE`) say so.
  (Plan 90's SUMMARY also lists the `LegacyReason::ForeignOwner` doc; at `7466ad82` that doc states
  the account-independent verify reason, not the time-of-check premise.) A re-read of the DACL
  after the receipt is written is NOT implemented (deferred, section 8). No end-to-end plant was
  confirmed: such an ACE would have to match the child's per-session restricting SID, and an
  AppContainer or Low-IL plant carries a Low label, which verify rejects. The ForeignOwner shape is
  covered by the forced-verdict seam and the leaf-identical capped DACL; no confined child can be run
  against a foreign-owned sink without elevation, so the confined-child evidence for the unguarded shape
  is the WriteRestricted and AppContainer probes above. The foreign-owner write (UAT row (d), which runs
  NO confined child and tests the unguarded WRITE path only) and the fresh-host ProgramData write (row
  (e)) are proven by the sixth UAT run (2026-10-27): (d) printed `r7_unguarded verdict=Legacy(ForeignOwner)
  guard=Ok receipt_written=true descriptor_unchanged=true unguarded_hint_seen=true`, and (e) printed
  `r7_fresh verdict=Legacy(UntrustedAncestor("C:\\ProgramData\\nono-r7-fresh")) guard=Ok receipt_written=true
  descriptor_unchanged=true unguarded_hint_seen=true twin_removed=true`. Every other Legacy shape keeps the
  guard and its D-04 degrade.
  **Pre-round-7 measurements (`legacy_real`, `cr01_grant`; plans 46 to 61, for the WriteRestricted
  child under the OLD Low label):** append, overwrite, rename,
  WRITE_DAC and WRITE_OWNER are denied to the child, but **the child deletes its own and other
  sessions' chain files** when they are not held (`own_delete_denied=false`,
  `foreign_delete_denied=false` on both shapes). The user holds FILE_DELETE_CHILD on a user-owned legacy
  sink, and a `WRITE_RESTRICTED` token's restricted pass checks only generic-write bits, which hold
  neither DELETE nor FILE_DELETE_CHILD, so no DENY ACE on the session SID can stop it (measured with a
  `0x1301ff` DENY ACE, plan 126.1-47). The `other_user_sink_mask` was `0x001201bf` on `legacy_real` (no
  WRITE_DAC, WRITE_OWNER, DELETE or FILE_DELETE_CHILD for another user) and `0x001f01bf` on `cr01_grant`
  (another user CAN re-ACL and so delete), which is why that grant is withdrawn (section 6.4). **Since
  round 6 a Legacy sink is never silent and a broad grant is refused:** the first time a process meets
  a Legacy sink it logs one `nono_security` warning naming the sink and the reason (once per sink path
  per process, section 5; R5-B-WR-04), and a Legacy sink on which Everyone, Authenticated Users, Users
  or Interactive holds any `REACL_OR_DELETE_CLASS` right (the `cr01_grant` shape) is refused with no
  write, by the guard and by the writer, for every session (`refuse_broad_grant`,
  `broad_principal_can_reacl_or_delete`; operator default "broad-grant refusal ON"; tests
  `broad_grant_rows`, `broad_grant_sink_refused`). **Since plan 126.1-73 (R6-B-IN-02) the broad rule
  runs over every walked ancestor too:** `HeldVerdict.broad_ancestor` is the first walked ancestor,
  top-down, that carries a broad grant (computed for every verdict, also under the trusted-chain test
  seam), and a Legacy sink is refused when its own DACL OR any walked ancestor is broad, in the CLI guard
  and writer and in the broker guard and writer (`broker_refuse_broad_grant`). The refusal names the
  ancestor (`BROAD_GRANT_ANCESTOR_REFUSAL`; section 5) and, when the ancestor is above the sink's parent,
  says the printed commands do not change it (`BROAD_GRANT_ABOVE_PARENT_NOTE`). Tests
  `broad_grant_ancestor_refused`, `broad_grant_ancestor_control`, `broad_grant_ancestor_refused_under_seam`,
  `broad_grant_ancestor_hint_forms`, broker `broker_broad_grant_ancestor_refused`; perturbations P4 and
  P5 of plan 73. A read-only `icacls` of this host's real chain (plan 73) found no broad ancestor.
- **What closes the legacy delete of a LIVE segment (plans 126.1-52, -61, -67; R5-B-WR-02,
  R5-B-IN-02, R5-C-IN-04, R5-C-IN-10):** agent sessions refuse a legacy sink (step 2 above), so an agent
  session's child never runs on one. For every session that wrote a chain record, including non-agent
  sessions, the supervisor holds that session's own live CLI segment `<sid>.jsonl` open without
  FILE_SHARE_DELETE from after the attestation gate (stage `ChainHold`, before resume) until the job is
  EMPTY (`ChainFileHold`; share mode chosen only in `open_chain_file_hold`: read access,
  `FILE_SHARE_READ | FILE_SHARE_WRITE`; `hold_session_chain_file`; `attach_session_chain_hold` through
  the seam `chain_hold_outcome`; owned by `ProcessContainment`). The broker holds its own live segment
  `<sid>.broker.jsonl` the same way (`BrokerSegmentHold`, `broker_open_segment_hold`, the same share
  mode) from its `Ran` write until `WaitForSingleObject` on the child returns and `GetExitCodeProcess`
  has read the exit code (`run_keeps_hold_until_wait`). Both writers still resume and append while the
  file is held (`chain_hold_blocks_delete_keeps_writer_appending`, `broker_segment_hold_blocks_delete`).
  **Every chain-file open is no-follow (plan 126.1-77, R6-B-WR-02):** the CLI resume read
  (`read_existing_segment`), the CLI append (`ReceiptWriter::write_receipt`), the CLI chain hold
  (`open_chain_file_hold`), the broker resume read (`broker_read_existing_segment`), the broker append and
  the broker segment hold (`broker_open_segment_hold`) all open through the core
  `nono::open_file_no_follow` (`FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`, OPEN_EXISTING,
  the caller's access plus `FILE_READ_ATTRIBUTES`; plan 126.1-72), which refuses a reparse point and a
  directory THROUGH THE OPENED HANDLE with `<path>: is a reparse point (link); refusing to follow it` /
  `<path>: is a directory, not a regular file`; a `NotFound` keeps the absent-file branch. Every
  chain-file open shares `READ | WRITE` and never `DELETE` (`CHAIN_FILE_SHARE`, broker
  `MIRROR_CHAIN_FILE_SHARE`). So there is no reparse point anywhere the writer follows: the sink, every
  ancestor and every chain file. Measured on this host, which lets the user create a FILE symlink
  non-elevated (`symlink_privilege=true` in all four symlink tests): a planted `<sid>.broker.jsonl` file
  symlink to another protected segment of the same user is refused by the broker writer, the segment
  hold and the whole `broker_emit_receipt_into` flow, and the victim's bytes are unchanged
  (`broker_resume_refuses_symlink_segment`); with the hold reverted to a following open (perturbation P3b
  of plan 77) the hold bound the VICTIM segment. Further tests `resume_refuses_junction_segment`,
  `resume_refuses_symlink_segment`, `append_refuses_link`, `chain_hold_refuses_junction`,
  `broker_resume_refuses_junction_segment`, `broker_hold_refuses_junction`; secondary structural guards
  `chain_file_opens_are_no_follow` (0 `OpenOptions::new()` in `receipt_sink.rs` production code) and
  `broker_chain_file_opens_are_no_follow`. Also measured: `std`'s `OpenOptions` does not set
  `FILE_FLAG_BACKUP_SEMANTICS` (without it a directory or junction open fails "Access is denied" before
  any attribute check, so it is added), and `FILE_READ_ATTRIBUTES` was not needed for the attribute read
  on this host (it is still added; the chain-file DACL grants it). The FILE-symlink refusal on a host
  where only an administrator can create a symlink is proven by the sixth UAT run (2026-10-27) (block
  R7-S created the link elevated, then `r7_symlink_segment_refused`: writer, hold and verify each refuse,
  with a following-read positive control; it printed
  `r7_symlink writer_refused=true hold_refused=true verify_failed=true target_unchanged=true link_follows_control=true`,
  the writer and hold each `is a reparse point (link); refusing to follow it`, verify
  `FAILED (foreign: the segment is a reparse point)`).
  A link planted in a CAPPED sink fails closed earlier, by access: it inherits only SYSTEM and
  Administrators, so the user's open is denied before the reparse check (plan 87, measured). **Hard
  links (accepted residual, T-126.1-305):** a hard link is not a reparse point and is not refused;
  creating one to a protected chain file needs `FILE_WRITE_ATTRIBUTES` on the target, which the chain-file
  DACL (`0x0012008D` for the user, OWNER RIGHTS read) grants to no non-trusted principal.
  **Hold identity (plan 126.1-67; extended by plan 126.1-77):** the held file must be the session's own:
  through the HELD handle the supervisor requires the protected chain-file shape (`check_chain_file_shape`
  against the current user) and that the last record's `receipt.session_id` equals the session id
  (`last_record_session_id`; file contents are never echoed). Since plan 126.1-77 the broker checks the
  tail too (`broker_hold_segment(path, session_id)`, `broker_last_record_session_id`; a torn tail fails
  closed), and RESUME is bound to the session in both mirrors (`resume_point` /
  `broker_resume_point`: a last record that does not name the writer's session is refused with
  `refusing to resume <path>: its last record does not name this session`; tests
  `resume_refuses_other_session_tail`, `broker_resume_refuses_other_session_tail`,
  `broker_hold_refuses_other_session_tail`). A file index compare was not used: `MetadataExt::file_index`
  is unstable on Rust 1.82. **Withdrawn (R6-B-CR-01):** "the sandboxed child cannot create in the sink
  (`sink_create_denied=true` on every measured shape), so it cannot plant a substitute". That evidence was
  the `WriteRestricted` child only; on a Legacy sink under the phase-118 Low label the PTY arm's Low-IL
  child COULD create (measured, plan 74 control: `control_create=succeeded`). What holds now: the
  Low-IL arms never run beside a non-Hardened sink (W6, above); under the Medium `NO_WRITE_UP` guard a
  Low-IL child's create is measured denied (plan 74); the WriteRestricted and AppContainer children are
  denied the create on the guarded and on the unguarded Legacy shapes (plans 46 and 75); and verify fails
  a Low-labelled segment (section 4). A same-user UNSANDBOXED process is the user (out of the threat
  model). Tests `chain_hold_refuses_foreign_shape`, `chain_hold_refuses_wrong_session_tail`,
  `broker_segment_hold_refuses_substitute`. **Drained before release (plan 126.1-67; plan 126.1-76,
  R6-C-IN-01):** `release_session_guards` drains the job (terminate, then the `ActiveProcesses == 0`
  poll) whenever a record hold, a chain hold OR a sink guard is present (`hold.is_some() ||
  chain.is_some() || sink.is_some()`), so a non-agent session's chain hold, and a sink guard alone (a
  non-agent session whose chain hold degraded but whose DENY ACE is on a Legacy sink), are released only
  after the job is empty; on a drain timeout the holds are leaked until supervisor exit with
  `JOB_DRAIN_TIMEOUT_WARNING` (tests `release_drains_when_chain_hold_present`,
  `release_drains_when_only_sink_guard`, `release_close_only_without_holds`; perturbation P5 of plan 76).
  Measured live, non-elevated:
  - CLI hold, direct probe on `legacy_real` (plan 126.1-52, `sink_acl_probe_live_chain_hold`):
    `chain_hold_probe shape=legacy_real own_rename_denied=true own_delete_denied=true foreign_delete_succeeded_control=true writer_append_while_held=true child_exits=[0, 0]`;
  - CLI hold on a REAL non-agent launch through `execute_direct`, whose own child runs
    `del /q <sink>\*.jsonl` (plan 126.1-67, `chain_hold_live_real_launch`):
    `chain_hold_launch_probe shape=legacy_real own_chain_survived=true foreign_deleted_control=true child_exit=0`
    (with the `ChainHold` stage removed the same run printed `own_chain_survived=false`);
  - broker hold, real Low-IL child after the broker's real PTY-arm guard (plan 126.1-61,
    `broker_segment_hold_live_low_il`; under the pre-round-7 Low label):
    `broker_hold_probe shape=legacy_real verdict=(Legacy, Descriptor) guard_label_rid=0x1000 guard_label_mask=0x6 deny_ace=false segment_held=true own_rename_denied=true own_delete_denied=true foreign_delete_succeeded_control=true child_exits=[1, 0]`
    (with `FILE_SHARE_DELETE` added to the hold: `own_rename_denied=false own_delete_denied=false`).
    Since plan 126.1-74 the same probe runs two rows. The `old_low` row (the Low label applied AFTER
    every guard run, because every write re-guards) reproduces the line above with
    `foreign_delete_succeeded=true`; the `guard` row, under the Medium `NO_WRITE_UP` guard, printed
    `broker_hold_probe shape=legacy_real row=guard verdict=(Legacy, Descriptor) guard_label_rid=0x2000 guard_label_mask=0x1 guard_label_flags=0x0 deny_ace=false segment_held=true own_rename_denied=true own_delete_denied=true foreign_delete_succeeded=false child_exits=[1, 0]`:
    the Low-IL child's delete of an UNHELD segment is denied by integrity, and the held segment's rename
    and delete are refused by integrity before the hold is consulted ("Access is denied.", not a sharing
    violation). On a guarded Legacy sink the broker hold is therefore defence in depth against this
    child; it still matters where integrity does not apply (a Medium-IL same-user process).
  In the pre-round-7 lines the positive control shows the same child still deletes an unheld file in
  that sink. **The broker hold ends when the broker's DIRECT child exits (R5-B-WR-02 PARTIAL, W3):** the
  Low-IL child's descendants can outlive it in the job until the CLI drains. On a sink where the Low-IL
  arm can run (a Hardened sink, since W6) the descendants carry the same Low-IL token and meet the same
  hardened DACL (no DELETE or FILE_DELETE_CHILD for any non-trusted principal) and Medium label; on the
  `legacy_real` shape under the Medium `NO_WRITE_UP` guard such a child was measured unable even to
  delete a closed segment (`foreign_delete_succeeded=false`). If a closed broker segment is deleted
  anyway, verify FAILS the session's missing expected segment (`MISSING (expected for token arm ...)`,
  section 4). The residual (other sessions' closed segments on a legacy sink) is in section 8.
- **A failed hold (plan 126.1-67, R5-C-IN-03).** For an agent session a failed or identity-refused hold
  is a post-spawn refusal at stage `ChainHold` (one corrective `Refused` record). For a non-agent
  session `record_chain_hold_failure` either logs ONE fixed `nono_security::telemetry_degraded` line,
  `the live chain file could not be held; another process may delete or replace it on a legacy sink`
  (`CHAIN_HOLD_DEGRADED_WARNING`; it no longer says the outcome was not durably recorded, because the
  record WAS written), or, under `RequireReceipts`, aborts with `LayerAttestationFailed` for
  `EnforcementReceiptEmitter` and the reason `receipt chain hold failed under require_receipts policy:
  <cause>` (section 5). A launch with no session id has no chain file to hold, and the hold is skipped
  silently. **Since plan 126.1-76 (R6-C-IN-02) a non-agent session whose gate wrote no chain record skips
  the hold quietly too:** the gate's sink-dir layer reports `GateReport { chain_written }`
  (`apply_startup_attestation_gate_reporting_with_sink_dir`), `attach_session_chain_hold(p,
  gate.chain_written)` passes it on, and `chain_hold_outcome` returns `Ok(None)` before opening anything,
  with no log line, when `!is_agent && !chain_written` (the receipt write itself already degraded under
  D-04 and said so). **Withdrawn (R6-C-IN-02):** "a visible degrade for a non-agent session" for a launch
  whose receipt was not written; the degrade line fired for a chain file that was never written. An agent
  session's hold is attempted regardless (its chain write is mandatory, so a failure refuses). Tests
  `chain_hold_outcome_seam` (extended: 0 opener calls and an empty `capture_logs` for a never-written
  chain), `gate_reports_chain_written`; perturbation P6 of plan 76. A broker whose
  `Ran` write or hold fails has no hold and logs one warning (D-04). A hard kill of the supervisor or the
  broker closes its hold with the process. Test `chain_hold_outcome_seam` drives all five arms of the
  decision (agent `Err`, non-agent degrade with the fixed line, non-agent `RequireReceipts` abort, no
  session id, real protected file).

Tests (in addition to those named above): `sink_shape_hardened_variants`, `sink_shape_legacy_variants`,
`ensure_sink_guarded_hardened_writes_nothing`, `ensure_sink_guarded_creates_missing_sink_hardened`,
`ensure_sink_guarded_refuses_a_non_directory_sink`, `chain_file_created_protected`,
`chain_file_resume_refuses_foreign_shape`, `sink_sid_guard_no_write_without_ace`,
`sink_verdict_label_read_failure_is_err`, `guard_refuses_junction_without_writing`,
`race_classified_not_adopted`, `legacy_sink_warns_once_per_path`, `protected_file_create_exact_dacl`
(core), `mandatory_label_aces_truncated_second_ace_is_err` (core), `walk_refuses_intermediate_junction`
(core), `walk_short_name_fails_closed` (core), `agent_sink_hardened_required` (asserts the legacy
descriptor is unchanged and no label written), `agent_sink_hardened_accepted`,
`agent_files_refused_dir_removed_on_hardened_sink`, `chain_hold_missing_chain_file_is_err`; live
(ignored) `sink_acl_probe_live_child`, `sink_acl_probe_live_root`, `sink_acl_shape_live_readonly`,
`sink_acl_probe_live_chain_hold`, `chain_hold_live_real_launch`, `broker_segment_hold_live_low_il`.
Every %TEMP% scratch-sink test runs under the `cfg(test)` trusted-chain seam
(`test_sink_root::Override::with_trusted_chain`), which skips ONLY the Ancestor rule (the walk, the
reparse refusal and the final-path checks always run; test `seam_still_refuses_reparse`), and each
asserts that the same tree is `Legacy(UntrustedAncestor)` without it; the real-chain tests never use
it. Secondary structural guards: `agent_sink_production_steps_provision_first`,
`chain_hold_attached_after_gate_before_resume` (now also asserts the call to `chain_hold_outcome`),
`run_keeps_hold_until_wait` (broker), `agent_hold_job_single_owner` (`RecordHold`, `SinkSidGuard`,
`ChainFileHold`).

**The broker mirror (plans 126.1-46, 126.1-59, 126.1-60, 126.1-61; R5-B-WR-01, R5-B-WR-02).**
`nono-shell-broker` writes its own `<sid>.broker.jsonl` segment and cannot use `receipt_sink.rs`. It
hand-mirrors the whole round-6 rule, and the mirror is now checked on behaviour, not only on constants:
- the classifiers (`broker_classify_sink_sddl` with the owner and every-label rules,
  `broker_classify_ancestor_sddl`, `broker_broad_principal_can_reacl_or_delete`, `mirror_alias_to_sid`
  with the same eight aliases) run every row of the CLI's `sink_rule_rows.txt` (`broker_sink_rule_rows`,
  printed `checked sink=30 ancestor=17 broad=16` at plan 71; since plans 73 and 75 the floors are 34
  `sink` rows and 9 `guard` rows, read by `broker_sink_rule_rows` and `broker_guard_rows`; its
  perturbations failed only the broker while the CLI's own table test stayed green); the alias map is
  read from the CLI source
  (`broker_alias_map_complete`); constants are compile-time checked against windows-sys;
- the verdict (`broker_sink_verdict_held`) has the CLI's order: absolute path, long form, holding open,
  descriptor and labels by handle, no-follow walk, final-path checks, parent hold, Ancestor rule; the
  guard, the writer (for its life) and `BrokerSinkSidGuard::drop` go through it; a missing sink is
  created by `broker_create_missing_sink` and a concurrent creator's directory is classified, never
  adopted; the Legacy warning is once per sink path per broker process (each broker process serves one
  launch); a broad grant is refused with no write;
- the base comes from argv only if it canonical-compares equal to the OS known folder, and the known
  folder (long form) is what is used (`broker_receipt_sink_dir`; R5-B-WR-05 broker half);
- a broker that cannot guard or write logs the CLI's remedy for the same one of the four causes, ending
  on the CLI's prose terminator, and never the core's per-user `(OI)(CI)F` grant or "user profile" text;
  output equality is pinned by the committed fixture `crates/nono-cli/src/sink_hint_texts.txt` on both
  sides (`sink_hint_texts_match_file`, `broker_hint_matches_cli_texts`) and every mirrored text is
  compared exactly by `broker_sink_rule_matches_cli`;
- the segment is created with `create_file_with_protected_dacl` and the same four entries, appended
  only, and held as described above;
- round 7 mirrors every round-7 rule in the same commits, each pinned by `broker_sink_rule_matches_cli`
  or a broker behaviour or structural test: the label rule (plan 73), the ancestor broad rule (plan 73), the Medium
  `NO_WRITE_UP` guard and its read-back (plan 74), the no-follow parent hold at create (plan 74), the
  unguarded decision and the LegacyUnguarded warning (plan 75), the PTY decision before the `Ran` write
  (plan 76), the no-follow chain-file opens, the session-bound resume and hold, and the chain-file read
  and create errors (plan 77).

Observed live (plan 126.1-61, `broker_untrusted_ancestor_probe`, %TEMP% only, before round 7): a broker
guard on a hardened sink under a user-owned chain reports `Legacy(UntrustedAncestor("C:\Users\OMack"))`,
then fails the label write on the OWNER-RIGHTS-capped sink with the LegacyGuardFailed remedy, so no record
is written (D-04). Since plan 126.1-75 that shape (labels passing) is written unguarded with the
LegacyUnguarded warning. **Withdrawn (plan 126.1-76, W6):** "The broker's PTY arm is not refused on a
Legacy sink"; it is refused, before the `Ran` write, on every sink that is not Hardened (above).
Residual: the shared `unknown-session.broker.jsonl` (section 8).

**Daemon tenants are not agent sessions.** `nono-agentd`'s `handle_launch` refuses any agent-block
profile before `launch_agent` (`agent_daemon/control_loop.rs`, D-14; section 5), and the daemon binary
does not include `agent_session_files` or `exec_strategy_windows`. Its tenant launches keep the
legacy-tolerant `ensure_sink_guarded` and have no chain-file hold; the AppContainer daemon child on a
legacy sink was not measured (section 8).

**Revoke.** `finish_agent_session` runs after `execute_direct` and after `execute_supervised_runtime`
return, before the after-hook and `std::process::exit` (`finish_agent_session` and its two call sites in `execute_sandboxed`,
`crates/nono-cli/src/execution_runtime.rs`; secondary source-scan guard `agent_wiring_every_exit_site_follows_a_finish_call`). The revoke runs
at most once across `finish`, `Drop`, the console handler and the panic hook (`run_revoke_once`,
`agent_session.rs`), with the client's 4 s timeout (`DEFAULT_REVOKE_TIMEOUT`, `agent_key.rs`; lowered
on a console close event, "Teardown bounds" below), and writes `<sid>.end.json` with `key_revoked` true
or false (`write_end_record`, `agent_session.rs`). The console handler covers
`CTRL_C/BREAK/CLOSE/LOGOFF/SHUTDOWN` and returns FALSE so default termination still happens
(`ctrl_handler`, `agent_session.rs`).

**Session guards outlive the job: released only after the job is empty, or, on a pre-resume refusal,
while the only process is still suspended (its primary thread never ran) (R2-B-CR-02, plan
126.1-29; R3-B-WR-03, R3-B-IN-01, R3-B-IN-02, plan 126.1-41).** The supervisor's record hold
(section 6.2) and the receipt-sink DENY ACE guard (`SinkSidGuard`, whose drop revokes the DENY ACE
for the session SID on the receipt sink) are both owned by the job's containment object
(`ProcessContainment`, `launch.rs`). `attach_record_hold` is called inside `spawn_windows_child`
before `ResumeThread` and `attach_sink_sid_guard` (`launch.rs`) right after the process handle
exists, so no instant exists in which a running job has no owner for either. The main child no
longer carries the sink guard (`WindowsSupervisedChild::Native` lost its `_sink_sid_guard` field),
so dropping the main child cannot lift the sink ACE while a grandchild that carries the session
token is still running. When the containment is dropped, `release_containment` (`launch.rs`)
calls `drain_job_then_release` (`launch.rs`): terminate the job, poll `ActiveProcesses` every
10 ms until it reports zero (`drain_job`, `launch.rs`; a failed query counts as not empty),
close the job handle, and only then drop the hold and, after it, the sink guard. The bound is
`JOB_DRAIN_BOUND` = 5 s (`launch.rs`). If the job has not emptied in 5 s both are deliberately
leaked (`mem::forget`): the record handles and the sink DENY ACE stay in place until the supervisor
exits, and a `nono_security` warning is logged (since plan 126.1-67 its text is fixed:
`the session job did not empty within the drain bound; held session files stay held until supervisor
exit`, `JOB_DRAIN_TIMEOUT_WARNING`). A surviving grandchild that loops on deleting the records can
therefore no longer outlive the hold. Since plan 126.1-52 the containment also owns the chain-file hold
(`ChainFileHold`, above): it is released together with the sink guard, as the tail `(sink, chain)`
(sink guard first, then the chain hold), and it is leaked with them on a drain timeout. **Since plan
126.1-67 (R5-C-IN-10, R5-B-IN-02) the drain runs whenever a record hold OR a chain hold is present**
(`release_session_guards`, generic over the job operations so the fake-`JobOps` tests drive the
production rule; `ProcessContainment::drop` calls it with `JOB_DRAIN_BOUND` and `Win32JobOps`), so a
NON-agent session that wrote a chain record also keeps its chain hold until the job is empty. **Since
plan 126.1-76 (R6-C-IN-01) a sink guard alone drains too** (`hold.is_some() || chain.is_some() ||
sink.is_some()`; test `release_drains_when_only_sink_guard`): a non-agent session whose chain hold
degraded keeps its DENY ACE on a Legacy sink until the job is empty. Only a session with no record
hold, no chain hold and no sink guard keeps the old order: close the job handle, with no terminate or
drain (test `release_close_only_without_holds`). **Withdrawn (R6-C-IN-01):** the plan-71 text "Only a
session with neither hold (no session id, or no receipt written) keeps the old order: close the job
handle, then drop the sink guard", which released a sink guard inside the asynchronous
`KILL_ON_JOB_CLOSE` window. **Withdrawn:** the earlier text "after the
job close otherwise" for a non-agent chain hold (R5-C-IN-10: `KILL_ON_JOB_CLOSE` starts termination
asynchronously, so a grandchild had a short window after the hold dropped). Teardown cost of the new
drain, measured non-elevated (plan 126.1-67): releasing a containment that holds a chain file, job
already empty, took a median of 34 µs over 5 runs (30 µs before the change); a whole non-agent launch
of `cmd /s /c exit 0` through `execute_direct`, teardown included, took a median of 137.1 ms (134.7 ms
before; run-to-run noise). The normal-case added cost is one `TerminateJobObject` on an empty job plus
one `QueryInformationJobObject`. The worst case is `JOB_DRAIN_BOUND` = 5 s, reached only when a process
in the job does not die after `TerminateJobObject`. On a hardened sink the sink guard holds no ACE and
its drop writes nothing (plan 126.1-45). Side effect: `execute_direct` / `execute_supervised` can take
up to 5 s longer to return if the job does not empty, and agent runs, and non-agent runs that wrote a
chain record, terminate surviving descendants when the main child exits.

**The one exception is the pre-resume refusal (R3-B-IN-01).** `refuse_spawned_child`
(`launch.rs`) drops the record hold (`take_record_hold`) BEFORE it terminates the process,
because the corrective reconcile has to delete `.agent.json` and rewrite `.receipt.json`, and a held
handle blocks both. Every stage that reaches it (job assignment, resource limits, attestation gate,
chain-file hold (`ChainHold`), hold hand-off, the resume itself) runs before a successful
`ResumeThread`, so the only process is
still suspended: its primary thread never executed an instruction and no other process exists in the
job. The handler is deliberately not reordered; it is the wording that was wrong.

**`KILL_ON_JOB_CLOSE` is a backstop, not the guarantee (R3-B-IN-02).** For an agent session the
revoke context holds a duplicate of the job handle (`attach_job`, `agent_session.rs`) so that the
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
tenants are not agent-key sessions). **Since plan 126.1-97 (R7-C-IN-04) the scan reads the whole
crate:** a sorted std-only walk of every `.rs` file under `crates/nono-cli/src` (`rs_files_under`; 146
files measured, floor 136), with the owners named by path in `HOLD_GUARDS` (the daemon's `SinkSidGuard`
owners folded in) and `ALLOWED_DEFINERS` (`agent_session_files.rs`, `receipt_sink.rs`), each definer
allowed only the guard whose `struct` it defines. The three files on which `production_code_of_any`
panics (`cfg_test_regions.rs`, `dynamic_tokens.rs`, `proxy_runtime.rs`; deferred item 42) are listed in
`RAW_SCANNED` and scanned as raw text, a superset of their production code, so they fail closed; a stale
row in either table fails. In-memory probe `single_owner_scan_sees_outside_files`; perturbations P4, P4b
and P5 of plan 97 went RED (P4b on the floor: `the src walk covered only 25 files (floor 136)`).
Live: `agent_files_acl_live_grandchild` (a delete-looping `cmd`
grandchild started by the child; `heartbeats>=3 grandchild_delete_denied=true records_intact=true
last_chain_outcome=Ran`), run by `scripts/uat-126.1-req-end-25.ps1`. Since plan 126.1-42 (R3-B-IN-04)
the probe also has to show that the grandchild OUTLIVED the main child: the main child's last step
creates a `main_exit` marker, a sampler reads the job's process list while the real launch runs
(`QueryInformationJobObject`, the test-only `AgentKeySession::job_process_ids`), and
`liveness_samples_after_main_exit` (named `heartbeats_after_main_exit` until plan 126.1-69, R5-C-IN-07;
it is a count of job samples, not of heartbeats, and can exceed `heartbeats`) counts the samples that
list a process which ran alongside the main child after the main child (pid from the `Ran` receipt) is
no longer listed. Each unit is one liveness sample, not a file heartbeat (a file heartbeat landed in the
0 to 100 ms window between the main child's exit and the supervisor's exit poll only about two runs in
three). The measurement line appends `main_exit_marker=<bool> liveness_samples_after_main_exit=<n>`
and the script requires
`main_exit_marker=true` and `>= 1`. The count proves survival past the main child's exit, not for how
long. The two live probes are serialised by a process-wide lock (`live_probe_serial`) because the
revoke slot is process-global. Unit test
`agent_files_acl_probe_counts_only_liveness_after_main_exit`. Since plans 126.1-52 and 126.1-53 the
sampler decodes the job list soundly (`job_ids_from_buffer`, `offset_of!` base pointer, bounded reads)
and only a COMPLETE sample is a measurement: a sample the buffer could not hold (`ERROR_MORE_DATA`, or
more ids listed than it holds) fails the probe as "too many processes", never as "none"; a sample with
fewer ids listed than the job counts as assigned, without overflow, caught a process entering or
leaving the job and is skipped (the line prints `racing_samples_skipped=<n>`; one live run had 58). Test
`job_process_ids_offset_and_more_data`.

**Console handler and panic hook drain the job first, and stay quiet on every thread (plan 126.1-29;
plan 126.1-42, R3-B-WR-02, R3-B-IN-03).** `attach_job` (`agent_session.rs`, reached through
`register_agent_job`, `launch.rs`, from both `execute_direct` and `execute_supervised`) gives the
session's revoke context a duplicated job handle; the call refuses an unregistered or different
session, so an agent run fails closed if its session is not registered. The console handler body
(`ctrl_event_body`, called by `ctrl_handler`) and the panic hook body (`panic_revoke_with`) terminate
and drain that job (`drain_registered_job`) and only then revoke and write `.end.json` (all in
`agent_session.rs`). They are quiet in the sense that no `tracing` event can reach
a writer lock on ANY thread they involve: the whole body, the refusal emitter included, runs under a
no-op dispatcher (`silenced`); the revoke worker thread installs one inside its closure; and
the revoke's tokio runtime installs one on every thread it starts, the blocking pool that DNS
resolution uses included (`AgentKeyClient::revoke_blocking_quiet`, `crates/nono-proxy/src/agent_key.rs`,
`quiet_runtime`). This does not depend on the global subscriber. Since plan 126.1-51
(R4-A-IN-01) `revoke_blocking_quiet` honours its `cap` itself: it ends its runtime with
`shutdown_background()` (in `revoke_blocking_quiet`, `agent_key.rs`) instead of dropping it, so a blocking-pool task stuck in
DNS resolution is detached rather than waited for (test
`agent_key_quiet_revoke_returns_at_cap_with_stuck_blocking_task`: `Err(Timeout)` within 2 s with a 10 s
stuck task and a 300 ms cap). The non-quiet `revoke_blocking` (`agent_key.rs`, the normal `finish`
path, not a console-close path) still drops its runtime normally (section 8). A foreign `.end.json` is
quarantined silently, the `.foreign` file being the evidence. The wait for the revoke worker is a
channel `recv_timeout`, never a `join` (`run_off_runtime_bounded`, `revoke_quiet_bounded`, and since
plan 126.1-84 `revoke_blocking_bounded` for the Normal path too); a worker that does not answer in
time is abandoned and the session is recorded `key_revoked: false`. **Since plan 126.1-84 (R6-C-IN-07)
the silence is asserted for real:** `guard_quiet_paths_unchanged` runs in an isolated child process,
installs a global `tracing_subscriber` whose writer counts every event from ANY thread and blocks, runs
the Ctrl+C console body and the panic body, and asserts `quiet_events == 0` with a positive control (a
`tracing::warn!` outside `silenced` must raise the count). The old form asserted `capture_logs(..)` empty
around bodies that run under `silenced`, so it could not fail (perturbation P4b of plan 84: an event on
the revoke WORKER thread, which the old form could not see, now fails it).

**Teardown bounds (plan 126.1-42; the close path rewritten by plan 126.1-84, R6-C-WR-01).**
`ctrl_budget` (`agent_session.rs`) picks the budget:

| Trigger | Job drain | Revoke timeout | Worker wait margin | Worst case |
|---|---|---|---|---|
| Panic hook | `TEARDOWN_DRAIN_BOUND` 2 s | client revoke timeout 4 s (`DEFAULT_REVOKE_TIMEOUT`, `agent_key.rs`) | `REVOKE_JOIN_MARGIN` 0.5 s | 2 + 4 + 0.5 = 6.5 s (it waits on no lock: `try_lock` only) |
| `CTRL_C_EVENT`, `CTRL_BREAK_EVENT` (`FULL_BUDGET`) | 2 s | 4 s | 0.5 s | 6.5 s for its own waits; it takes `run_lock` with a plain lock (no OS deadline applies to these events) |
| `CTRL_CLOSE_EVENT`, `CTRL_LOGOFF_EVENT`, `CTRL_SHUTDOWN_EVENT` (`CLOSE_BUDGET`, `os_deadline = true`) | `CLOSE_EVENT_DRAIN_BOUND` 0.5 s | capped at `CLOSE_EVENT_REVOKE_CAP` 3 s | 0.5 s | both lock orders counted at compile time, below |

The OS ends the process about 5 s after a close, logoff or shutdown handler starts
(`OS_CLOSE_DEADLINE_MILLIS` = 5000). **Since plan 126.1-84 (R6-C-WR-01) every wait on the close path is
bounded, in BOTH orders of the `run_lock` race.** On a close event the handler records
`close_event_at` (`RevokeCtx::close_event_at`, a `OnceLock<Instant>`, first set wins) BEFORE it drains;
it then takes `run_lock` with `lock_until` (a `try_lock` poll every `CLOSE_HANDLER_LOCK_POLL` = 10 ms) up
to `close_event_at` + `CLOSE_HANDLER_LOCK_DEADLINE` (= 5000 - 500 = 4.5 s) and, at that deadline,
returns WITHOUT revoking (the holder runs `revoke_once_serialized`, which sets `done` first, so a late
handler never starts a second revoke). Every revoke-worker wait, Normal (`finish`, `Drop`) and Quiet
(handler, panic hook), waits in `REVOKE_WAIT_SLICE` = 50 ms slices and re-reads `close_event_at` each
slice; once it is set the deadline is lowered to `close_event_at` + `CLOSE_EVENT_REVOKE_CAP` +
`REVOKE_JOIN_MARGIN` (`revoke_deadline`; lowering is never a widening). The stale-projection retry
(`remove_stale_projection_bounded(path, abort_sleeps)`) checks `abort_sleeps()` before every pause, and
`retry_stale_projections` passes `|| close_event_at.get().is_some()`, so after the event it takes no
further pause (each file is still attempted once). The two orders, each with
`CLOSE_PATH_MIN_SLACK_MILLIS` = 500 ms of stated slack, are compile-time asserts in
`agent_session.rs`:
- **HANDLER-FIRST** (`CLOSE_HANDLER_FIRST_MILLIS`): drain 500 + revoke cap 3000 + join margin 500 + 0
  stale pause = **4000 ms**; 4000 + 500 < 5000 (actual slack 500 ms);
- **MAIN-FIRST** (`CLOSE_MAIN_FIRST_MILLIS`, the main thread holds `run_lock` when the event lands):
  revoke cap 3000 + join margin 500 + one `STALE_PROJECTION_RETRY_GAP` 50 (the pause already in
  progress) + one `CLOSE_HANDLER_LOCK_POLL` 10 = **3560 ms** from the event; 3560 + 500 < 5000 (actual
  slack 940 ms).
The 500 ms slack in each is the stated purpose for the only steps with no bound of their own: the
refusal emitter's and `.end.json`'s file I/O. Perturbations of plan 84: `CLOSE_EVENT_REVOKE_CAP` = 4.5 s
fails both asserts (`error[E0080]: evaluation panicked: HANDLER-FIRST: ...` and `... MAIN-FIRST: ...`); a
1000 ms `STALE_PROJECTION_RETRY_GAP` fails MAIN-FIRST alone. Tests `close_handler_bounded_when_main_holds_lock`
(a thread holds `run_lock` for 30 s; the handler returns in [4.4 s, 5.0 s] with 0 revokes),
`main_revoke_shortened_after_close`, `stale_retry_no_sleep_after_close` (2 attempts in under 50 ms with
the event, 10 attempts and at least 400 ms without), `close_event_stale_retry_within_budget` (both
projections held: the handler returns within `CLOSE_HANDLER_FIRST_MILLIS` + 250 ms). **Withdrawn
(R6-C-WR-01):** the plan-67 budget `CLOSE_PATH_BOUNDED_WAITS_MILLIS` = 500 + 3000 + 500 + 400 = 4400 ms
(those constants are gone), which counted only the handler's own waits and not its unbounded `run_lock`
wait. **The remaining plain lock waits on the close path are brief by construction** (named in the
`agent_session.rs` module doc): the registration slot (`lock(registered)`; `register` and
`AgentKeySession::drop` now move the old value out and drop it after the release, so no destructor runs
under it), `ctx.target` and `ctx.refusal_emitter` (outside the revoke body only `attach_session` holds
them, and it now drops the old values after the release; the revoke body holds them across the emitter
and `.end.json` I/O, but only under `run_lock`, which the handler already holds when it takes them), and
`ctx.refused_projection` (store, clone, take; no I/O, no sleep, no nested lock). Outside a close event
the Normal revoke keeps the client's 4 s plus the 0.5 s join margin. The containment drain added by plan 126.1-67 is NOT on this clock:
it runs on the supervisor's main thread when `execute_direct` returns, never on the handler thread and
never under `run_lock`, and only agent sessions install the close handler. If the OS ends the process
during a close event, every held handle (records, chain file, job) closes with it; the ORDER in which
the OS closes the job handle and the chain-hold handle at process death is not defined (section 8).
The panic hook is bounded even when the worker is stuck.

**Residuals of the teardown paths (plan 126.1-42; accepted unless stated).**

- **Withdrawn (R6-C-WR-01, plan 126.1-84):** "A normal-path revoke holds [`run_lock`] for at most the
  4 s revoke timeout; on a close event that wait is outside the budget". Since plan 84 the handler's
  `run_lock` wait on a close event is bounded at 4.5 s after the event (`lock_until`), and the holder's
  revoke and stale retry are shortened once the event is recorded, so both lock orders are counted
  (HANDLER-FIRST 4000 ms, MAIN-FIRST 3560 ms, each plus 500 ms slack). What remains: if the HOLDER's
  emitter or `.end.json` I/O overruns the 500 ms slack, the handler gives up at 4.5 s without revoking,
  returns, and the default handler ends the process mid-write (the same outcome as the OS deadline,
  0.5 s earlier); the key TTL is then the backstop (T-126.1-321, accepted). Ctrl+C and Ctrl+Break keep
  the plain `run_lock` wait (they have no OS deadline).
- The refusal emitter that the console path runs (it writes the post-mint `Refused` receipt when the
  session directory has none) has no bound of its own. It runs under the no-op dispatcher but does
  file I/O, after the revoke and before `.end.json`: a stuck emitter delays or prevents `.end.json`,
  not the revoke. Its log output on this path is now suppressed. Its I/O and `.end.json`'s are what the
  close path's 500 ms slack is for (above).
- A revoke worker abandoned at its bound may still complete its request after the handler returned.
  `.end.json` then says `key_revoked: false`, which is the conservative reading (the key may in fact
  have been revoked). Since plan 126.1-51 the same holds for a blocking-pool resolver thread that
  `revoke_blocking_quiet` detaches at its cap: it may finish later, and the record stays
  `key_revoked: false`.
- Processes that a WriteRestricted child starts through a broker service, outside the job (COM, WMI,
  Task Scheduler), are neither drained nor ended by any of this: section 8.

Tests: `agent_hold_job_ctrl_terminates_first`, `agent_hold_job_panic_hook_terminates_first`,
`agent_hold_job_panic_hook_no_tracing` and `agent_hold_job_console_path_quiet` (each runs in a fresh
single-test child process because tracing callsite interest is process-global, installs a blocking
subscriber with `set_global_default`, starts a control thread that must stay blocked, and asserts the
revoke completed: the stub saw exactly one revoke and `.end.json` has `key_revoked: true`),
`agent_hold_job_quiet_worker_bounded`, `agent_hold_job_close_event_bounds`,
`agent_hold_job_close_event_drain_uses_close_bound`, `agent_hold_job_job_handle_owned` (load-sensitive:
it checks that a closed handle VALUE is invalid, and Windows reuses freed handle values, so under a
parallel full run it failed once in plan 84 and passed 5/5 alone; deferred, with a `CompareObjectHandles`
fix), `agent_hold_job_attach_refuses_unregistered_session`, and since plan 126.1-84 the four close-path
tests above and `guard_quiet_paths_unchanged`; in `nono-proxy`
`agent_key_quiet_runtime_silences_blocking_pool`, `agent_key_quiet_revoke_reaches_stub_once`,
`agent_key_quiet_revoke_cap_bounds_the_timeout`.

**Panic revoke is best effort (B-WR-07, plan 126.1-20; reworded by plans 126.1-29 and 126.1-42).**
`install_panic_hook` (`agent_session.rs`, its own `std::sync::Once`) chains a hook that calls
`panic_revoke` (`agent_session.rs`). The hook does not wait on a lock and takes no tracing writer lock on any
thread it involves (see above): it uses `try_lock` on the registration slot and on the revoke
serializer and returns at once if either is held (for example by the panicking thread itself).
**Its only waits are the job drain, bounded at 2 s, and the revoke worker, bounded at the 4 s revoke
timeout plus a 0.5 s margin through a channel `recv_timeout`; the hook returns within 6.5 s even
when the worker is stuck.** It runs the same at-most-once body, without the post-mint `Refused`
emitter. It covers a panic in any thread, including the proxy runtime threads (test
`agent_panic_hook_revokes_registered_session`). Since plan 126.1-84 its revoke-worker wait is
event-aware too, which can only shorten it. The console handler is different: it does wait on the
revoke serializer (`run_lock`): on a close event for at most 4.5 s after the event (`lock_until`, then
it returns without revoking), on Ctrl+C or Ctrl+Break with a plain lock ("Teardown bounds" above).

**Not guaranteed.**

- A hard kill of the supervisor (TerminateProcess, crash without unwinding, power loss) runs none of
  the four triggers. The agent key then stays valid until its TTL expires; no `.end.json` is written;
  the record hold is lost with the process (only the job's kill-on-close remains, section 6.2; every
  handle closes with the supervisor, so it does fire). The sink guard's revoke does not run either, so
  on a LEGACY sink the session SID's DENY ACE stays on the receipt sink and names a SID that no longer
  exists (`deferred-items.md`, leaked dead-SID ACEs; a hardened sink never gets one). The chain-file hold
  closes with the process, so on a legacy sink a child that is still alive can then delete its own
  chain file until the job's kill-on-close ends it.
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
`launch.rs`; pinned end to end by `agent_record_e2e_child_env_keeps_proxy_vars_and_loopback_no_proxy`,
`crates/nono-cli/src/exec_strategy_windows/agent_e2e_tests.rs`):

| Variable | Value | Source |
|---|---|---|
| `NONO_RECEIPT_PATH` | `C:\ProgramData\nono\receipts\<sid>\<sid>.receipt.json`, plain drive form, absolute | `agent_session_files.rs` (`env_pairs`), `child_visible_path` (`agent_session.rs`) |
| `NONO_AGENT_RECORD_PATH` | `C:\ProgramData\nono\receipts\<sid>\<sid>.agent.json`, plain drive form, absolute | same |
| `NONO_SERVICE_<NAME>_URL` | `http://127.0.0.1:<port>/svc/<service_id>`, one per `inject_on` entry | `session_service_env_vars` (`session_route.rs`) |
| `NONO_PROXY_TOKEN` | the per-run proxy session token (64 hex chars) | `ProxyHandle::env_vars` (`crates/nono-proxy/src/server.rs`); `test_proxy_env_vars` |
| `HTTP_PROXY`, `HTTPS_PROXY`, `http_proxy`, `https_proxy` | `http://nono:<session token>@127.0.0.1:<port>` | `ProxyHandle::env_vars` (`server.rs`) |
| `NO_PROXY`, `no_proxy` | `localhost,127.0.0.1` plus any bypass hosts | `ProxyHandle::env_vars` (`server.rs`) |
| `NONO_NO_PROXY` | canonical form of the same bypass list | `ProxyHandle::env_vars` (`server.rs`) |
| `NODE_USE_ENV_PROXY` | `1` | `ProxyHandle::env_vars` (`server.rs`) |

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
`http://127.0.0.1:<port>` followed by `ServiceId::route_path()` (`crates/nono/src/receipt.rs`),
which is also the path the route is registered under (`route_key`, `session_route.rs`). There is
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
(`INJECT_HEADER`, `session_route.rs`; route construction `session_route_config`) and forwards to `https://<service FQDN><upstream path>` on port 443,
verified against the system/webpki roots with exact hostname matching (D-03;
`session_route_upstream_hostname_mismatch_is_refused`). Proven at proxy-crate level by
`session_route_injects_agent_key_on_hometown` and `session_route_olive_carries_the_same_session_key`.
Responses observed by tests:

- wrong or missing session token: 401, nothing forwarded (`session_route_wrong_session_token_is_refused_and_not_forwarded`);
- key past `expires_at`: 401 with an empty body, nothing forwarded, never re-minted. The deadline is
  checked at lookup and again immediately before the credential is injected, so a request that was
  slow to arrive cannot carry an expired key (`deny_session_expired`, `reverse.rs`;
  `agent_key_injection_e2e_expired_key_is_401_and_never_reminted`,
  `session_route_expiry_recheck_at_injection`, plan 126.1-16);
- `/svc/<service>` for a service not in `inject_on`: the connection is closed with no response and
  nothing is forwarded (`agent_record_e2e_service_not_in_inject_on_has_no_env_var_and_no_route`);
- a malformed request (section 3 (e)): `400`, or `408` when the request line, header block or body is
  not received in time.

`127.0.0.1` is in `NO_PROXY`, so an HTTP client that honours `NO_PROXY` connects to the route directly
rather than through `HTTP_PROXY`.

**Variables removed from the inherited environment** of an agent session's child, matched ASCII
case-insensitively (`is_agent_scrubbed_env_name`, `launch.rs`): `NONO_RECEIPT_PATH`,
`NONO_AGENT_RECORD_PATH`, every name starting with `NONO_SERVICE_`, and the variable named by an
`env://NAME` user-key URI (`denied_env_for`, `agent_session.rs`). nono's own values are appended
afterwards. Tests: `agent_record_e2e_spoofed_contract_variables_do_not_reach_the_child`,
`agent_env_scrub_removes_spoofed_contract_variables`, `agent_sentinel_full_run_neither_key_in_log_files_env_or_argv`.

**The user key is refused under any name, by reference and by value (R2-B-CR-03, plans 126.1-27 and
126.1-28).** The scrub above only removes the one variable the user key is read from. Two further
refusals cover the other ways the same secret could reach the child or a route. Both are refusals
(the launch stops before any process exists), not filters, and neither message shows a value or the
variable name.

1. *By reference (plan 126.1-27).* `refuse_user_key_reuse` (`profile/agent.rs`; classifier
   `credential_ref_reads_user_key`) runs at both launch sites right after
   `validate_agent_profile_location` (`prepare_run_launch_plan`, `launch_runtime.rs`; `run_sandbox`,
   `command_runtime.rs`), before any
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
   environment pair. `check_agent_env_pair` (`launch.rs`) guards the three push sites of
   `build_child_env_from` (inherited, `NONO_CAP_FILE`, `config.env_vars`): it refuses on a digest match
   under any name, inherited or appended, and refuses an appended variable named like the user-key
   source (`denied_env`); an inherited denied name is still silently scrubbed. `check_agent_env_final`
   (`launch.rs`) re-sweeps the COMPLETE vector at the tail of `build_child_env_from` and the broker
   environment pairs just before the broker block is rebuilt, so a push anywhere else
   (`append_windows_runtime_env`, cwd finalisation) is still covered. `build_child_env` and
   `build_child_env_from` return `Result` for this reason; the refusal happens in
   `spawn_windows_child` before `CreateProcess`. Message: `agent session: a child environment variable
   carries the user key or names its source; refusing to start (the value is not shown)`. The proxy
   half: `SessionSetup::refuse_user_key_credentials` (`session_route.rs`, called from
   `start_inner`, `server.rs`) compares the digest with every STATIC route credential
   (`CredentialStore::any_loaded_credential_has_digest`, `credential.rs`, never the session-key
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
propagates (`agent_user_key_value_loaded_secrets_zeroized_on_refusal`). Both digest comparisons are
constant time: the proxy's comparison with route credentials (`token::constant_time_eq`,
`credential.rs`; plan 126.1-40) and, since plan 126.1-52 (R4-B-IN-01), the supervisor's comparison
of a child-environment value (`UserKeyDigest::matches`, `agent_session.rs`, through
`nono_proxy::token::constant_time_eq` over a `Zeroizing` candidate digest; test
`user_key_digest_matches_constant_time`). **Withdrawn:** the earlier residual "the supervisor-side
compare is a plain `[u8; 32]` equality and is NOT constant time" (former section 8 item; R4-B-IN-01 is
closed). The `nono-agentd` daemon launch path builds its own environment and has no user key.

**A user key may not share a name with a variable that template expansion reads (plan 126.1-47,
R4-B-IN-05).** `expand_vars` and its helpers read `HOME`, `XDG_*` and the Windows temp and app-data
variables and print the expanded path in skip warnings and errors, so `user_key: "env://XDG_CONFIG_HOME"`
plus `$XDG_CONFIG_HOME/x` in the same file would have printed the key. `validate_user_key`
(`profile/agent.rs`) now refuses an `env://NAME` equal, ASCII case-insensitively, to any entry of
`TEMPLATE_ENV_NAMES` (`profile/mod.rs`: `HOME`, `USERPROFILE`, `HOMEDRIVE`, `HOMEPATH`, `TMPDIR`,
`TEMP`, `TMP`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME`,
`XDG_RUNTIME_DIR`, `APPDATA`, `LOCALAPPDATA`, `NONO_TEST_HOME`), with the unchanged
`user_key_refusal` text (section 5). Tests: `agent_user_key_template_env_refused` (behaviour, including
case variants); secondary structural guard `template_env_names_cover_expand_vars` (every
`env::var("..")` name read by `expand_vars`, `resolve_user_config_dir`, `home_dir`, `validated_home`,
`resolve_home_env`, `validated_tmpdir` and `nono_home_dir` must be listed). **Its limit (deferred, plan
126.1-85 carry-forward):** it sees only LITERAL names (`env::var("..")`); a non-literal read such as
`env::var(SOME_CONST)` in `expand_vars` would go unseen. The sink-side test below uses the strict
matcher since plan 126.1-85; this one does not yet.

**Nor with a variable the receipt-sink resolution reads and may print (plan 126.1-68, R5-C-IN-08).**
`resolve_sink_base` reads `PROGRAMDATA` and, although since plan 126.1-57 it RETURNS the OS known folder
(never the environment text), `validate_and_join_sink_base` still embeds the environment value in its
refusals ("did not resolve to an absolute path", "is not the OS-resolved machine-wide ProgramData root",
"is owned by the current user"). So `user_key: "env://PROGRAMDATA"` could have printed the key.
`validate_user_key` now also refuses an `env://NAME` equal, ASCII case-insensitively, to any entry of
`SINK_ENV_NAMES` (`profile/mod.rs`: `PROGRAMDATA`, `ALLUSERSPROFILE`, `PUBLIC`, `ProgramFiles`,
`ProgramW6432`, `CommonProgramFiles`, `CommonProgramW6432`), with the same fixed `user_key_refusal`
text. The predicate is "a name whose value nono reads and may print": only `PROGRAMDATA` is read by
sink resolution today; the six others are the machine-folder siblings the child-environment redirect
rewrites, listed as a precaution (`ProgramFiles(x86)` and `CommonProgramFiles(x86)` cannot be an
`env://` body, which admits only `[A-Za-z_][A-Za-z0-9_]*`). Tests: `agent_user_key_sink_env_refused`
(every entry in three casings refused, the name never echoed; `env://PROGRAMDATA_X` and
`env://PUBLIC_KEY` accepted); secondary structural guard `sink_env_names_cover_resolve_sink_base` (it
derives the read set from `receipt_sink.rs` itself: the bodies of `resolve_sink_base`,
`resolve_sink_base_from`, `validate_and_join_sink_base`, `resolve_sink_dir` and EVERY production
`env::var` in the file, so a read moved into a new helper is still seen; measured read set
`{"PROGRAMDATA"}`). **Since plan 126.1-85 (R6-C-IN-03)** it scans the item-aware production code
(`cfg_test_regions::production_code`, with the late production symbol `fn sddl_rights_to_mask(` asserted,
replacing the `\nmod tests {` cut), matches every `env::var(` / `env::var_os(` with any argument and
FAILS on a non-literal one (`env_reads_strict`: `non-literal env read: <line>`), and refuses
`GetEnvironmentVariableW` (test `sink_env_names_strict_matcher_probe`; perturbation P5 of plan 85).
**Since plan 126.1-97 (R7-C-IN-03)** `env_reads_strict` also sees a bare read through an import
(`env_imports`): a single, multi-line, nested-group (`use std::{env::{..}}`), `as`-aliased or glob
`use std::env` import makes a word-bounded bare `var(` / `var_os(` a read. It refuses (as `Err`)
`vars` / `vars_os` in any spelling, a reader named but not called (`.map(env::var)`) and an aliased
`std::env` module (`use std::env as e;`). Tests `env_reads_strict_bare_imported`,
`env_reads_strict_refuses_vars`; perturbation P3 of plan 97. Its
scope is one file by design: a read moved to another file needs that file added. **Watch items, not covered:** `SystemRoot` and `windir` are read on the agent
`nono run` path (`append_windows_runtime_env`, `system32_exe`, several core paths) and are in neither
list; whether any of their values reaches printed text was not audited.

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
`http://nono:<session token>@127.0.0.1:<proxy port>` (`ProxyHandle::env_vars`, `server.rs`). The lowercase `http_proxy` /
`https_proxy` and `NODE_USE_ENV_PROXY=1` are also set (`ProxyHandle::env_vars`). The agent session path
reuses the ordinary proxy start, which copies `handle.env_vars()` into the child env
(`proxy_runtime.rs`) and then appends the `NONO_SERVICE_*` variables. Tests:
`agent_record_e2e_child_env_keeps_proxy_vars_and_loopback_no_proxy` (perturbation-checked: removing
the loopback seed in `server.rs` made it fail), `test_proxy_env_vars` (`server.rs`).

**(b) `NO_PROXY` is NOT empty.** It is seeded with `localhost,127.0.0.1` (`ProxyHandle::env_vars`), then
any bypass hosts are appended (`ProxyHandle::env_vars`). The seed is cleared only when
`managed_loopback_upstream` is true (`ProxyHandle::env_vars`), and `start_inner` (`server.rs`; reached
from `start` and from `start_with_session_routes`, `session_route.rs`) always sets it false in this fork; session routes target `https://<fqdn>` upstreams, never loopback. An injected FQDN is never a
`NO_PROXY` entry (asserted by the test above). Tests:
`test_no_proxy_empty_when_no_non_credential_hosts` (asserts exactly `localhost,127.0.0.1`),
`no_proxy_pipeline_preserves_localhost_and_loopback_bypass`, `test_no_proxy_excludes_credential_upstreams`.

**(c) Reachability of an injected service (D-02).** The injected FQDNs are reachable only through their
injecting route, in every way this proxy can see. Three rules, all in `nono-proxy`:

1. **CONNECT and forward HTTP.** The host-only predicate `RouteStore::session_host_match`
   (`crates/nono-proxy/src/route.rs`) is three-state. `Injected` (the host normalises to an
   injected FQDN in any port, case, trailing-dot or IDNA spelling, or an un-normalisable host whose
   delimiter-separated pieces include one) is denied with audit category `SessionInjectedHostBypass`.
   `Unparseable` (a malformed host that names no injected service, for example `a%00b`) is also
   denied, audited as `HostDenied` with the reason "malformed host in an agent session: cannot be
   proven not to be an injected service" (`session_gate_denial`, `server.rs`). `NotInjected` hosts
   follow the profile allowlist as before. An IP literal never matches. Applied to the CONNECT gate
   and to absolute-form forward HTTP. Tests: `session_route_connect_refusal_spelling_table`,
   `session_route_connect_refusal_idn_spelling`, `session_route_connect_refusal_forward_http_table`,
   `session_route_connect_refusal_non_injected_host_still_tunnels`,
   `session_reach_three_state_predicate`, `session_reach_unparseable_audited_as_host_denied`,
   `agent_connect_e2e_injected_fqdn_refused_in_every_spelling`,
   `agent_connect_e2e_non_injected_hosts_are_not_refused_by_the_session_gate`.
2. **Profile routes.** A route from the profile (or any non-session route) whose upstream targets an
   injected FQDN, in any spelling, or a `*.zone` wildcard covering one, is refused when the session
   routes are merged (`merge_session_routes`, `route.rs`); an upstream that cannot be parsed or
   normalised is refused too (fail closed). Tests: `session_reach_profile_route_to_injected_host_refused`,
   `session_reach_unparseable_route_upstream_refused`, `session_reach_unrelated_route_kept`.
3. **Allowlist (plan 126.1-26).** The session proxy refuses an empty allowlist, any allow-all entry
   and any malformed entry before it binds a port (`validate_session_allowlist`,
   `session_route.rs`, called first in `start_with_session_routes`), and then forces a
   strict host filter. "Allow-all" is decided by ONE classifier,
   `nono::net_filter::allow_entry_is_allow_all` (`crates/nono/src/net_filter.rs`): true exactly when
   the entry parses to `HostPattern::Any` (a bare `*`); an entry that does not parse is an error, never
   "not allow-all". The CLI mirror (`validate_inject_allowlist`, `profile/agent.rs`, Windows only)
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
`inject_on` service (`session_service_env_vars`, `session_route.rs`); `ProxyHandle::env_vars` emits none and no `*_BASE_URL`
for session routes (`session_route_handle_env_has_only_d04_vars_no_base_url`). Inherited names with
the `NONO_SERVICE_` prefix are dropped case-insensitively (`is_agent_scrubbed_env_name`, `launch.rs`). Tests:
`agent_record_e2e_service_not_in_inject_on_has_no_env_var_and_no_route`,
`agent_record_e2e_spoofed_contract_variables_do_not_reach_the_child`,
`agent_env_scrub_removes_spoofed_contract_variables` and `..._case_insensitively_by_prefix_class`.

**(e) Request framing and deadlines (plans 126.1-15 and 126.1-16).** The proxy parses the client's
header block once, before method dispatch, with a strict RFC 9112 parser
(`parse_request_headers`, `crates/nono-proxy/src/http_headers.rs`). Refused with
`400 Bad Request` (empty body, `Connection: close`; `refuse_malformed`, `server.rs`): non-UTF-8 or NUL bytes,
obs-fold, a line without a colon, an empty or non-token name, whitespace before the colon, any control
byte including a bare CR, a duplicate `Host`, `Content-Length`, `Authorization` or
`Proxy-Authorization` (identical values included), a non-digit or overflowing `Content-Length`, any
`Transfer-Encoding`, and data after the terminating empty line. Forward HTTP additionally requires the
`Host` header to equal the absolute-URI authority, else `400` and nothing is connected
(`forward_host_matches_authority`, `server.rs`). The upstream request then carries the proxy's own
`Host: <authority>`, never the client's (plan 126.1-39, below). The reason goes to the
audit trail (`MalformedRequest`) and the log; it never contains a header value. Tests:
`header_strict_*` (17), `header_strict_matrix_every_entry_path`.

Deadlines: the request line and header block must arrive within the header-read timeout, and every
request body read has a deadline (`REQUEST_READ_TIMEOUT`, 30 s, `reverse.rs`; on a session route the
body deadline is capped at the key's remaining TTL). On expiry the proxy sends `408 Request Timeout`
with `Connection: close` (`REQUEST_TIMEOUT_RESPONSE`, `server.rs`). Tests:
`header_read_deadline_idle_connection`, `session_route_expiry_read_deadline_caps_ttl`,
`body_read_helper_used_everywhere`, `proxy_state_dropped_after_idle_connection_deadline`.
**Bounded head and strict request line (plan 126.1-31; R2-A-WR-02, R2-A-IN-01, R2-A-IN-02).** This
replaces the earlier residual that the request line was read with an unbounded `read_line`.
`read_request_head` (`server.rs`) now reads BYTES, and every line goes through a `take` cap: the
request line at `MAX_REQUEST_LINE` = 8 KiB including the terminator (`server.rs`), each header
line at the remaining header budget (`MAX_HEADER_SIZE` = 64 KiB, `server.rs`) plus room for the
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
in a fixed 4 KiB buffer (`reject_and_drain`, `server.rs`), so the close is not a TCP reset that
destroys the response in flight. The strict request line, `parse_request_line_strict`
(`http_headers.rs`), is the single gate for CONNECT, forward and reverse requests (the reverse
parser delegates to it; `handle_connection`, `server.rs`, runs it before the header gate). It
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
(`head_mode`, `server.rs`: a line starting `CONNECT ` is `Connect`, anything else `Reverse`), so
an oversize or malformed CONNECT head is audited as `Connect`; before plan 126.1-37 it was audited as
`Reverse` (tests `head_reject_mode_connect`, `head_reject_400_and_408_drained`).

**Session-route client headers are allowlisted (plan 126.1-32; R2-A-WR-04).** On an agent session
route (`RouteStore::is_session_route`) the proxy forwards ONLY these client headers, matched
case-insensitively (`SESSION_ROUTE_FORWARD_ALLOWLIST`, `reverse.rs`; `filter_headers`,
`reverse.rs`): `accept`, `accept-encoding`, `accept-language`, `content-type`, `content-encoding`,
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
`assemble_upstream_request` (`reverse.rs`) builds the whole upstream request head push-only in ONE
`Zeroizing` buffer allocated at its exact final length (`upstream_request_len`, `reverse.rs`, with
checked arithmetic: an overflow is a `ProxyError::HttpParse` refusal) on the reverse path and both
SPIFFE handlers, so request assembly leaves no crate-owned copy of the agent key in freed, unzeroed
heap. The credential-bearing target (`url_path` and `query_param` modes), the upstream URL and the
wire path are exact-capacity `Zeroizing` strings; percent-encoding is done in place (byte-for-byte
equal to `urlencoding` for every printable ASCII byte); the `credential.rs` header values (`Bearer`,
basic-auth, formatted) are built in place by `copy_secret_exact` (`credential.rs`),
`build_bearer_value`, `build_header_value` and `build_basic_auth_value`, each
reserving its final length first. Tests: `session_key_zeroize_capacity_stable`,
`session_key_zeroize_capacity_stable_url_path_and_query_param`,
`session_key_zeroize_capacity_stable_spiffe_builder`, `session_key_zeroize_bytes_identical`,
`session_key_zeroize_length_overflow_is_a_refusal`,
`session_key_zeroize_percent_encoding_matches_urlencoding`, `session_key_zeroize_bearer_in_place`.

**Exactly which copies of a credential exist (plan 126.1-40; R3-A-WR-04, R3-A-WR-05; completed by plans
126.1-48, 126.1-49 and 126.1-50, R4-A-WR-02, R4-A-WR-03).** Earlier text said that no `format!`,
`replace` or `to_owned` is applied to a credential. That was too strong, and the round-3 list was
incomplete: the `url_path` load check still copied the probe through `path_is_ambiguous`, and the OAuth
capture, OAuth2 and jwt-bearer paths were never scanned (R4-A-WR-02, R4-A-WR-03). **Withdrawn (R5-A-IN-05,
R5-A-WR-01, R5-A-WR-02):** the plan-53 sentence that "every credential-handling file of the crate is
scanned, and the list below is complete". `auth.rs` was not scanned, serde_json dropped a parsed value
holding real tokens unzeroed on a trailing-data error, and the backstop copied every response key. After
plans 126.1-63 and 126.1-64 the no-copy scanner covers the TEN files named below (auth.rs added), and
`token.rs` and `http_headers.rs`, which handle only the child's own proxy session token, stay outside
it (the accepted session-token residual, item 11 of the list). The list below is the complete list of
copies this crate is known to leave; a scanner cannot prove absence (item 12). What is true now:

- *Fixed.* Each item names the mechanism and the behavioural test that proves it (the scanner is a
  secondary guard, below).
  1. **`url_path` probe (plan 40).** The probe and its baseline are built with `build_header_value`
     (`validate_substituted_url_path`, `credential.rs`), with no `str::replace`. Tests
     `credential_load_zeroize_url_path_probe_in_place` (18-row differential against the old logic),
     `credential_load_zeroize_header_capacity_exact`, `credential_load_zeroize_basic_auth_capacity_exact`.
  2. **`path_is_ambiguous` is a non-copying consumer of that probe (plan 48, R4-A-WR-02).** It used to
     copy the credential-bearing probe four times (`to_ascii_lowercase`, `decode_binary`,
     `from_utf8_lossy`, and `resolve_dot_segments`' `map(str::to_string)` one call deeper). Now
     (`path_is_ambiguous`, `config.rs`): `#` check and `?` split on the borrowed text; a
     `windows(3)` + `eq_ignore_ascii_case` compare for `%2e`/`%2f`; one shared zeroizing decode
     (`decode_path_zeroizing`, `config.rs`, returning `DecodedPath`: `Borrowed(&str)` or
     `Owned(Zeroizing<String>)`; urlencoding's owned buffer is moved, not copied, and invalid UTF-8 is
     repaired into an exact-size `Zeroizing<String>`; `None` on a failed reservation is "ambiguous",
     fail closed); character checks and the `//` + `..` rule over borrowed `split('/')`; and
     `resolve_dot_segments_borrowed`. The plain-`String` `resolve_dot_segments` is deleted.
     Tests: `path_is_ambiguous_matches_previous` (92 paths compared one by one with the old body, at
     least 25 ambiguous and 25 not), `path_is_ambiguous_decode_failure_is_ambiguous`,
     `decode_path_zeroizing_shapes` (pointer-equal borrow, buffer reuse, exact-size repair).
  3. **Forward-path gate (plan 40).** `forward_path_matches_policy` (`config.rs`) normalises
     through `normalize_path_zeroizing` (`config.rs`), which now uses the same
     `decode_path_zeroizing` and reserves every buffer at exact size; it returns `None` on allocation
     failure or size overflow, which the gate treats as a mismatch (fail closed). The comparison stays on
     the post-splice path (defence in depth). Tests `normalize_path_zeroizing_matches_normalize_path`;
     secondary guard `forward_path_gate_uses_zeroizing_normalizer` (since plan 126.1-50 it rejects any
     reference to `normalize_path` in any spelling, in the gate and in the normaliser's own body).
  4. **Buffered capture response read (plan 40).** `read_capped_response` (`reverse.rs`) grows into a
     NEW `Zeroizing` buffer (`append_zeroizing`) through a `Zeroizing` 8 KiB read buffer.
  5. **OAuth capture, response side (plan 49, R4-A-WR-03).** `decode_chunked_body` (`reverse.rs`)
     returns `Zeroizing<Vec<u8>>` at exact size (pass 1 sums the chunk sizes with `checked_add` over the
     shared parser `walk_chunks`; pass 2 fills a `try_reserve_exact(total)` buffer).
     `relay_response_with_capture` parses from a slice of the zeroizing read buffer or of that
     decode (the old `raw_body.to_vec()` is gone) into `ZeroizeOnDropJson`, whose
     `Drop` drains every object (keys zeroized) and zeroizes every string leaf iteratively
     (`zeroize_json_strings`). `rewrite_response_fields` MOVES each token into the store
     (`std::mem::take` into `Zeroizing`), leaving the slot to receive the phantom. **Since plan
     126.1-63 (R5-A-WR-01) the parse itself is zeroizing.** Round 5 showed that `serde_json::from_slice`
     runs `de.end()` AFTER building the value and drops it, real tokens included, unzeroed inside
     serde_json when trailing data follows; that a mid-parse error drops the partial map; and that a
     duplicate key drops the replaced value. Every token-bearing JSON body (the capture response here,
     the OAuth2 / jwt-bearer token response in Fixed item 7) is now parsed by ONE helper,
     `capture::parse_json_zeroizing`: `serde_json::Deserializer::from_slice`, then
     `ZeroizingValueSeed` (a `DeserializeSeed` whose `ZeroizingValueVisitor` builds the `Value` itself),
     then `ZeroizeOnDropJson::new(value)`, and only THEN `de.end()`, so a trailing-data failure drops a
     guarded, zeroized value. The visitor zeroizes the partial map or array, and the pending key, that a
     mid-parse error abandons, and on a repeated key it keeps the first key and its position, takes the
     new value (as `Map::insert` does under `preserve_order`) and zeroizes the replaced value AND the
     duplicate key. Every `serde_json::Error` is discarded at once, so no serde text reaches a log, an
     audit reason or an error. `arbitrary_precision` is not enabled in the dependency graph (checked
     with `cargo tree -e features -i serde_json`: `default`, `std`, `float_roundtrip`, `indexmap`,
     `preserve_order`), so numbers reach the visitor as `i64`/`u64`/`f64`; `parse_zeroizing_equivalent`
     (20 bodies equal to `serde_json::from_slice` and serialised identically, 200-deep nesting `Err` for
     both) would fail if that feature were ever unified on. The parsed value is therefore cleared on
     success and on every deny return, including the trailing-data, mid-parse and duplicate-key cases.
     Tests `parse_zeroizing_trailing_data`, `parse_zeroizing_mid_parse_error`,
     `parse_zeroizing_duplicate_key` (exactly one zeroize walk of the replaced value),
     `parse_zeroizing_equivalent`, `capture_relay_trailing_data_zeroized` (a 502, one audit denial, no
     token in the client bytes or the reason).
  5b. **The fail-closed backstop compares borrowed keys and builds no path strings (plan 126.1-63,
     R5-A-WR-02).** `reject_unrewritten_token_fields` (called before the rewritten body is released)
     used to build a `String` path for every key at every depth (`key.clone()`, `format!`), plain heap
     copies of keys that the crate itself treats as possibly token-bearing. It now walks with
     `reject_inner` over a stack of BORROWED keys (`Vec<Option<&str>>`: `Some(key)` for an object member,
     `None` for an array element) and compares each configured dot-path component by component
     (`p.split('.').map(Some).eq(stack)`); a configured path with an empty component never matches
     (mirroring `value_at_path_mut`, which walks objects only). The refusal text is built by
     `unrewritten_token_error` from a `'static` field name and the depth (the path is redacted, as
     before). **This also closed three path-collision bypasses of the old string walk, in shipped code**
     (each test FAILED on the old walk and passes now):
     - a dotted key: `{"a":{"b":{"access_token":"P"}},"a.b":{"access_token":"REAL"}}` with the
       configured path `a.b.access_token` passed the old walk, because the key `"a.b"` produced the
       same path string as the nesting `a` then `b` (`backstop_dotted_key_collision_denied`);
     - an array element against a key named like an index: `{"list[0]":{"access_token":"P"},"list":[{"access_token":"REAL"}]}`
       with `list[0].access_token` passed, because an array element's path `list[0]` equalled the key
       `list[0]`, which the rewrite does address (`backstop_array_index_collision_denied`);
     - an EMPTY key: `{"access_token":"P","":{"access_token":"REAL"}}` with the configured path
       `access_token` passed, because the old walk dropped `""` from the path. **This one needs no
       unusual configuration: it worked against the DEFAULT `access_token` capture configuration, so
       an upstream (or anything in front of it) could have the proxy forward a real `access_token`
       unrewritten to the child** (`backstop_empty_key_collision_denied`). It is recorded as an
       upstream-relevant finding in `deferred-items.md` ("From plan 126.1-71"); disclosure follows the
       push hold of GHSA-9r8q.
     The 25-row `backstop_behaviour_table` gives identical results on both implementations for every
     non-collision row; `backstop_error_redacts_path` and the secondary structural guard
     `backstop_builds_no_strings` (no `.clone()`, `format!(`, `.to_string()`, `.to_owned()`,
     `String::from(`, `push_str(` or `.collect::<String` in `reject_inner`) complete it.
  6. **OAuth capture, request side (plan 49).** `resolve_request_nonce_fields` (`capture.rs`) moves
     the resolved secret; `resolve_capture_request_body` (`reverse.rs`) returns
     `Zeroizing<Vec<u8>>` in every arm: a resolved body is held in `ZeroizeOnDropJson` and serialised by
     `json_to_vec_zeroizing` (`capture.rs`: a counting pass, `try_reserve_exact`, then the one
     `serde_json::to_writer` call in `write_json`; `Err` unless capacity equals length), and an
     unchanged body is an exact-size `Zeroizing` copy (`zeroizing_copy`, `reverse.rs`) of bytes that
     hold phantoms at most. Tests for items 5 and 6: `decode_chunked_zeroizing_capacity_exact` (14
     layouts plus 8 malformed bodies with the previous error text), `capture_relay_no_plain_body_copy`
     (identity, chunked and deny paths; the guard runs exactly once where a value was parsed),
     `capture_rewrite_moves_token` (the stored token's pointer equals the slot's original buffer),
     `resolve_capture_request_body_zeroizing`, `json_to_vec_zeroizing_exact`,
     `zeroize_json_strings_clears_everything`, `zeroize_json_strings_deep_nesting_is_iterative`,
     `zeroize_on_drop_json_runs_on_early_return`.
  7. **OAuth2 client-credentials and SPIFFE jwt-bearer exchange (plan 50).** Both grants send through
     `post_token_request` (`oauth2.rs`) and `build_token_http_request`: head and body are
     built into one exact-size zeroizing buffer, the form body by `build_form_body` (checked
     length, `try_reserve_exact`, in-place percent-encoding; no `format!`, no `urlencoding::encode`
     temporary holds a client secret or assertion), `Content-Length` with `push_decimal`. The response
     is read through `read_http_response` into `Zeroizing<Vec<u8>>` via `append_zeroizing`;
     `token_response_body` validates UTF-8 in place; `parse_token_response` parses through
     `capture::parse_json_zeroizing` (since plan 126.1-63; its error is the fixed `invalid JSON from
     token endpoint`, with no serde text, test `oauth2_parse_trailing_data_zeroized`) into
     `ZeroizeOnDropJson`, clamps `expires_in` to `MAX_EXPIRES_IN_SECS` = 365 days (plan 126.1-65,
     R5-A-WR-04; see "Time arithmetic on outside values" below), and `take_access_token` MOVES the token
     out into `Zeroizing<String>`. `fetch_token` (`spiffe.rs`) copies the JWT-SVID once, at exact size, from
     the `spiffe_workload` value into `Zeroizing<String>`. Tests: `oauth2_request_body_exact_and_identical`,
     `oauth2_request_head_exact`, `oauth2_request_wire_bytes_unchanged`, `oauth2_read_response_zeroizing`,
     `oauth2_access_token_is_moved` (the returned buffer is the slot's own allocation).
- *Copies that remain* (accepted; this is the complete list for `nono-proxy`):
  1. `KeyMaterial::duplicate_for_route` (`agent_key.rs`): `str::to_owned` into a `Zeroizing<String>`,
     exact size, one per injecting route. A copy of the agent key, held in zeroizing memory.
  2. `parse_mint` (`agent_key.rs`): serde_json deserialises the key straight into a
     `Zeroizing<String>`; when the JSON string contains escapes serde_json uses an internal scratch
     buffer this crate cannot zeroize. The mint response body is copied into an exact-size `Zeroizing`
     buffer, but hyper's original `Bytes` is not zeroized.
  3. T-126.1-212: the same serde_json escape scratch buffer while `parse_json_zeroizing` reads a
     captured OAuth response or an OAuth2 token response (same class as item 2). Since plan 126.1-63
     this is the ONLY copy left on that parse: the value dropped on a trailing-data, mid-parse or
     duplicate-key error is zeroized (Fixed item 5), and the backstop copies no key (Fixed item 5b).
  4. T-126.1-144: copies made outside this crate: the `url::Url` value parsed from the
     credential-bearing upstream URL (`url_path` and `query_param` modes only; the header modes never
     put the credential in a URL), hyper's `HeaderValue` and I/O buffers, tokio and tokio-rustls/rustls
     record buffers.
  5. The JWT-SVID inside the `spiffe_workload` crate's own SVID value (crate-external; this crate's one
     copy is exact-size zeroizing, Fixed item 7).
  6. `get_or_refresh` (`TokenCache` and `SpiffeAssertionTokenCache`, `oauth2.rs`) returns an
     exact-size `Zeroizing` clone of the cached access token on each call.
  7. `CapturePhantomStore::resolve` (`capture.rs`) returns an exact-size `Zeroizing` copy of the stored
     captured token for each resolution.
  8. The re-serialised forwarded capture response (`serde_json::to_vec` in
     `relay_response_with_capture`) is a plain buffer, but by then every token slot holds a phantom. The
     request body as read from the client holds phantoms only, never real tokens.
  9. `urlencoding::decode_binary` in the `Owned` case returns its own `Vec`: one buffer sized to the
     input, never reallocated, moved into `Zeroizing` at once, with no copy beyond it (reworded by plan
     126.1-71, R5-A-IN-05: its capacity is the input length, not the decoded length, as
     `decode_path_zeroizing_shapes` asserts).
  10. The tokio `BufReader` internal buffer (plan 126.1-39, T-126.1-173; below).
  11. The proxy session token handed to the sandboxed child (the `HTTP_PROXY` URL, the environment
      values and the `proxy_url` clones in `ProxyHandle::env_vars`) is built into plain `String`s. It
      is the child's own credential, not an upstream credential, and the child knows it by design.
  12. A scanner cannot prove the absence of copies (see the guards below).
- *The primary guards are the behavioural capacity, pointer and differential tests named above; the
  structural scanner is secondary.* The scanner `session_key_zeroize_no_format_with_secret`
  (`reverse.rs` test module) scans the production regions (test items skipped; it asserts that no
  `#[test]` is inside a region and panics on an empty one) of all ten files in `SCANNED`
  (`reverse.rs`, `credential.rs`, `session_route.rs`, `config.rs`, `agent_key.rs`, `server.rs`,
  `capture.rs`, `oauth2.rs`, `spiffe.rs`, and since plan 126.1-64, R5-A-IN-05, `auth.rs`, which holds the
  JWT-SVID and passes it to `spiffe::delegation_from_jwt`; test `session_key_zeroize_scans_auth_rs`
  shows that an in-memory copy added to auth.rs raises the finding count) TOGETHER, for copy forms applied to terms derived from a
  credential: `format!`/`format_args!`; `.to_string`/`.to_owned`/`.clone`/`.to_vec`/`.into`/`.into_owned`/`.concat`;
  `.replace`/`.replacen`/`.join`/`.repeat`; the case conversions; `String::from`/`Vec::from`/`Box::from`/
  `urlencoding::encode`/`from_utf8_lossy`/`decode_binary`/`serde_json::to_vec`/`serde_json::to_string`;
  the `.map(str::to_string)` family; `push_str`/`extend_from_slice`/`extend`/`insert_str`. Since plan
  126.1-48 it is interprocedural: a credential-valued argument makes the callee's parameter a term, to a
  fixpoint across all ten files (it panics past 64 rounds), and each finding names its call chain. Its
  terms are a fixed name list, bindings declared as `Zeroizing`/`KeyMaterial`/`ZeroizeOnDropJson`,
  every parameter and binding of a function that returns one of those, value-flow renames, and the
  results of calls that take such a value; `request` deliberately does not propagate. **Limits (do not
  read more into it):** closures, trait-object and generic dispatch and turbofish calls are not
  followed; `for` and `match`-arm bindings are not followed; struct fields (`state.session_token`) and
  the results of non-view method calls are not followed; macros are read as plain text; the capture
  bytes are terms only through their declared types, so removing a `Zeroizing<..>` annotation blinds it;
  a binding that only MENTIONS a term stays a local detection term but does not propagate (the narrowed
  rule of plan 126.1-48, accepted by the operator; the broad rule produced 133 false findings). Each
  allowlist entry carries an exact count and a reason (exact-size builders, error-text formats, host
  text, the session-token residual, the `connect_and_send` over-approximation of 9 `format!` sites), so
  one more copy in an allowlisted function fails. Self-tests: `session_key_zeroize_scanner_detects_callee_copy`,
  `session_key_zeroize_scanner_detects_new_forms`, `session_key_zeroize_scanner_follows_capture_bytes`.
- *The payload-surface scan* (`crates/nono-proxy/tests/payload_surface_scan.rs`, a secondary guard;
  plan 126.1-64, R5-A-IN-03) lists every production site that serialises or parses a JSON payload with
  serde_json in exactly five files: `reverse.rs`, `capture.rs`, `oauth2.rs`, `agent_key.rs`, `auth.rs`
  (`SCANNED_FILES`). It reads code only (comments removed, string, raw-string and char literal contents
  blanked, and the lexer must end in plain code at brace and paren depth 0, or the test fails). **Region
  rule (plan 126.1-83, R6-A-IN-01):** one state machine (`classify`) decides what is test code, by the
  SAME rule as the CLI's reference classifier and the reverse.rs stripper (below): a gated item OR a gated
  statement excludes exactly its own code; a gate is decided by a three-valued `cfg` evaluator (`test` is
  false, anything else unknown; a gate iff false), so `cfg(all(test, ..))` is a gate and `cfg(any(test,
  ..))` and `cfg(not(test))` are production; the opener uses the maximum brace depth reached on the line,
  so a one-line braced gated item (`#[cfg(test)] fn hook() {}`) closes on its own line; and a region that
  runs past an item at its target's indent panics `swallowed a sibling item`. **Withdrawn (R6-A-IN-01):**
  "only an ITEM-level `#[cfg(test)]` excludes code ... (a statement-level or match-arm `#[cfg(test)]` hides
  nothing)" and the module doc's "exactly their own item": the round-6 rule desynced on a one-line braced
  gated item and hid the NEXT production item. Since plan 126.1-95 an ITEM target's brace-less region
  closes at `;` only (a statement's at `;` or `,`). The scanner passes the shared table (29 cases since
  plan 95)
  (`payload_scan_passes_case_table`, `payload_scan_one_line_braced_item`,
  `payload_scan_sibling_invariant_fires`; perturbations P1 and P1b of plan 83 fail two independent
  detectors). **The class, as an exact list (plan 126.1-83, R6-A-IN-02):** `serde_json::from_slice` /
  `from_str` / `from_reader` and `to_vec` / `to_string` / `to_writer` (the `_pretty` forms match the same
  prefixes); the module paths `serde_json::de::from_*` and `serde_json::ser::to_*`;
  `Deserializer::from_slice` / `from_str` / `from_reader` and `Deserializer::new(` (with or without the
  `serde_json::` prefix); `::<Value>()` and `::<serde_json::Value>()`; `Value::from_str(`; and a
  `use serde_json::` import of a class function or of the `de` / `ser` modules (`CALL_PATTERNS`,
  `IMPORTABLE_FNS`; one hit per match start, so a fallback never double-counts; test
  `payload_scan_module_path_spellings`, perturbation P3 of plan 83). `KNOWN_SITES` has 6 entries, including
  `("parse_json_zeroizing", "Deserializer::from_slice")` and `("parse_mint", "from_slice")`, unchanged by
  the widening. **Imports and spellings (plan 126.1-95, R7-A-IN-01, R7-A-IN-02):** a multi-line
  `use serde_json::{..}` statement is joined before it is matched, so rustfmt's wrapped groups are seen;
  a glob anywhere in a `use serde_json..` statement counts as an import (conservative: it can only add a
  site, and an unknown site fails the `KNOWN_SITES` comparison); the import site is reported at the
  statement's first line, under the fn that encloses it. Patterns are matched on a whitespace-collapsed
  copy of the line, so spaced spellings (`serde_json :: from_slice(b)`, `s.parse::< Value >()`) match; the UFCS
  forms (`<Value as FromStr>::from_str(`, `<serde_json::Value as std::str::FromStr>::from_str(`) match
  through the pattern `FromStr>::from_str(`; and a turbofish is a site when its path's LAST segment is
  `Value` (`value_turbofish_starts`), so deep paths match and `.parse::<HeaderValue>()` does not. Tests
  `payload_scan_multiline_use_group`, `payload_scan_glob_use`, `payload_scan_spaced_spellings`,
  `payload_scan_negatives_unchanged`; perturbations P4 and P5 of plan 95. `KNOWN_SITES` over the five
  files is unchanged. **Outside the lexical scan (stated, not scanned):** `Display` / `.to_string()` /
  `format!("{value}")` on a `Value` (serde_json's `Display` serialises), a type-inferred `parse()`,
  a renaming alias (`use serde_json as sj;`), non-serde_json mechanisms, and files outside the five; the
  behaviour tests and code reading carry those (the module doc and
  `docs/cli/internals/security-boundary.mdx` say the same). The request-side parse `resolve_capture_request_body` (client bytes, phantoms only),
  the agent-key mint parse (deserialises straight into `Zeroizing<String>`, Copies-that-remain item 2)
  and the SPIFFE claims parses are deliberately outside the zeroizing-parse class of Fixed item 5.

**Time arithmetic on outside values (plan 126.1-65; R5-A-WR-04, R5-A-IN-06).** No value from outside
the crate can panic or wrap the proxy's time arithmetic. A token endpoint's `expires_in` is clamped to
`MAX_EXPIRES_IN_SECS` = 365 days when it is parsed (`parse_token_response`, which both caches use), and
every `Instant + Duration` in `oauth2.rs` goes through `deadline_after` (`Instant::now().checked_add`):
at cache start (`TokenCache::new` inside `CredentialStore::load`, and `SpiffeAssertionTokenCache::new`)
an unrepresentable deadline is the error `token expires_in out of range` (`initial_expires_at`); on a
refresh it is logged with fixed text and becomes "refresh on next use" (`refreshed_expires_at`), and
`get_or_refresh` computes the deadline BEFORE it swaps the new token in, so the cached token and its
deadline never disagree; the four freshness checks treat an unrepresentable `now + 30 s` as "not fresh"
(`still_fresh`). With the clamp neither error arm is reachable on any host; they back it. The SPIFFE
JWT-SVID's remaining lifetime is `exp_ts.checked_sub(now_ts)` (`remaining_secs`; overflow is the
`Credential` error `SPIFFE JWT-SVID expiry out of range`) and the "expired" message formats
`unsigned_abs()` (`expired_error`). Before, `expires_in = u64::MAX` panicked proxy start (`overflow when
adding duration to instant`, perturbation P1 of plan 65) or, on a refresh, every request on the route.
Tests: `token_response_expires_in_clamped`, `token_cache_new_huge_expires_no_panic` (a loopback endpoint
answering `expires_in: 18446744073709551615`), `token_cache_refresh_huge_expires_no_panic`,
`token_cache_unrepresentable_deadline_fails_closed`, `spiffe_remaining_checked`; secondary structural
guard `time_arithmetic_checked_structurally`. **Since plan 126.1-81 (R6-A-IN-03) that guard is
binding-aware** (`unchecked_instant_add`, a small tokenizer): it flags a `let` binding initialised
directly from `Instant::now()` / `tokio::time::Instant::now()` / `std::time::Instant::now()` followed by
`+`, `+=` or `.add(`, and `Instant::now() +` / `.add(` under any path prefix, while `checked_add`, a
field (`self.now`) and look-alikes (`snow`) are not flagged (nine probes caught, four negatives;
perturbation P3 of plan 81). **Its limits:** a binding from a helper that returns an `Instant`, a struct
field, or a function parameter of type `Instant` followed by `+` is outside the spelling guard; the
behaviour tests (`token_cache_new_huge_expires_no_panic` and the others above) stay primary. The
`oauth2.rs` module doc now names `capture::parse_json_zeroizing` as the token-response parse
(R6-A-IN-04). The `credential.rs` module doc no longer lists "exactly"
three remaining copies; it points to this section for the complete list (R5-A-IN-04).

**Forward HTTP closes and is time-bounded (plan 126.1-33; R2-A-WR-05).** `forward_headers`
(`server.rs`) drops every name in the shared `HOP_BY_HOP_HEADER_NAMES` list (`reverse.rs`:
Connection, Keep-Alive, Proxy-Connection, TE, Trailer, Upgrade) and every header the
client named in its `Connection` header, then appends exactly one `Connection: close`. Each upstream
read in the relay is bounded by an idle timeout `FORWARD_UPSTREAM_IDLE_TIMEOUT` = 30 s
(`server.rs`) and the whole relay, including writes to the client, by `FORWARD_RESPONSE_DEADLINE`
= 300 s (`server.rs`). On expiry the relay stops, the audit event is recorded with the status seen
so far and both sockets are dropped (the client sees a truncated response). Consequences: keep-alive to
the origin is gone, and **Upgrade/WebSocket over the forward path no longer works**. Tests:
`forward_close_hop_by_hop_stripped`, `forward_close_keepalive_origin_finishes`,
`forward_close_trickle_origin_deadline`, `forward_close_shares_hop_by_hop_list` (iterates the shared
constant so the lists cannot drift). The idle timeout is the same 30 s before the first byte as after
it; the connect timeout is unchanged.

**Forward HTTP: Host is pinned, the write is bounded, a hangup is audited (plans 126.1-37 and
126.1-39; R3-A-WR-01, R3-A-WR-02, R3-A-IN-07).** `forward_headers` (`server.rs`) writes
`Host: <authority>` first and unconditionally (built with `extend_from_slice`, no `format!`) and always
drops the client's own `host` field, so `Connection: host`, an absent `Host` or any casing cannot
remove or replace it: the upstream request carries exactly one proxy-written `Host`, the absolute-URI
authority. Tests: `forward_close_connection_host_nominated`, `forward_close_host_absent_and_case`. The
upstream request is written in 64 KiB chunks (`write_upstream_request`, `server.rs`,
`UPSTREAM_WRITE_CHUNK`) under the same `FORWARD_RESPONSE_DEADLINE`, and that deadline starts BEFORE the
write: an upstream that never reads is cut at 300 s and the relay is skipped. **Since plan 126.1-51
(R4-A-WR-01, R4-A-IN-04)** a forward write that times out OR fails with an I/O error is ONE
`UpstreamConnectFailed` denial with fixed text ("upstream request write timed out" / "upstream request
write failed", never the error's `Display`; the log carries only `e.kind()`) and the client gets
`HTTP/1.1 502 Bad Gateway` with `Content-Length: 0` and `Connection: close`, written under
`DENY_WRITE_BOUND` = 5 s (`deny_forward_upstream`; the constant was `FORWARD_DENY_WRITE_BOUND` until plan
126.1-64 made it `pub(crate) server::DENY_WRITE_BOUND`, shared with the reverse path). Before,
the timeout was recorded as an allowed L7 event with status 502 and no response was sent, and a write
I/O error escaped through `?` with no audit event and no response. Audit readers can now treat the
forward and reverse write failures the same way. Every forward `Instant` addition is checked: the relay
deadline and the per-read wake in `handle_forward_http` (`server.rs`) use `checked_add`, and an unrepresentable
deadline is refused with one denial "forward response deadline out of range" plus a 502. Tests:
`forward_upstream_write_error_audited`, `forward_unrepresentable_deadline_refused`,
`forward_close_upstream_never_reads_deadline` (now asserts the 502 and exactly one Deny with status
`None`). The chunking is needed on Windows: a single 15 MiB `write_all` is absorbed whole by the
socket buffers, while a chunked write blocks after about 128 KiB. A client that hangs up mid-response
now ends the relay loop instead of returning an error, so the one audit event (status seen so far)
is still recorded. Tests: `forward_close_upstream_never_reads_deadline`,
`forward_close_client_write_error_audited`.

**Proxy lifetime: shutdown ends every connection (plan 126.1-37; includes a planner-found item).**
`accept_loop` (`server.rs`) gives each spawned connection task a clone of the shutdown receiver and
races `handle_connection` against `wait_for_shutdown`. The losing future is dropped: its
sockets close and its `Arc<ProxyState>`, which holds the session agent key, is released;
`active_connections` is decremented on both arms. `wait_for_shutdown` returns when the value is `true`
OR the sender is gone, and the accept loop's own arm uses it: a dropped `ProxyHandle` is a shutdown,
and the accept loop no longer busy-spins on a closed channel (measured before the fix: 1,300,736 loop
iterations in 1 s). `impl Drop for ProxyHandle` also sends `true`; that send is belt and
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

**Accept errors back off, and a connection slot cannot leak (plan 126.1-51; R4-A-IN-02, R4-A-IN-03).**
`accept_loop` (`server.rs`) delegates to `run_accept_loop`. After an `accept()` error the
loop waits `ACCEPT_ERROR_BACKOFF` = 100 ms in a `select!` with the shutdown signal, so a
persistent error no longer spins, and it warns at most once per `ACCEPT_ERROR_LOG_INTERVAL` = 5 s
(`AcceptErrorLog`, with a saturating "N similar errors suppressed" count). The connection
count is a drop guard: `ConnectionSlot` increments `active_connections` in `acquire` and
decrements it in `Drop`, and the slot moves into the connection task, so a panicking task can no longer
leak its slot. Since plan 126.1-64 (R5-A-IN-03) the limit check, `ConnectionSlot::acquire` and the
spawn live in `spawn_connection_with` (the handler is injectable and is called INSIDE the spawned task,
so a panic while the handler builds its future is covered too); `spawn_connection` is a one-line call
of it with `handle_connection`. Tests: `accept_loop_error_backoff` (2 to 15 attempts per second against
an always-failing accept, at most two warnings, exit within 200 ms of shutdown),
`connection_slot_released_on_panic` (the slot alone) and `spawn_connection_slot_released_on_panic` (a
real loopback stream through `spawn_connection_with` and a handler that panics: the count returns to its
start; with a bare `fetch_add`/`fetch_sub` the test failed, `a panicking handler leaked its slot`).
Since plan 126.1-81 (R6-A-IN-03) `spawn_connection_delegates` pins `spawn_connection`'s body to the single
call `spawn_connection_with(stream, addr, state, shutdown_rx, ..)` with `handle_connection(s, &st).await`
and no `tokio::spawn`, so the slot test keeps covering production (perturbation P4 of plan 81: a
non-delegating body compiled, the slot test still passed, and the new test failed).

**Reverse exchanges close and are time-bounded (plan 126.1-38; R3-A-WR-03).** Every reverse upstream
request (plain credential routes, session routes, capture routes and both SPIFFE handlers) always
carries `Connection: close` (`CONNECTION_CLOSE_LINE`, `reverse.rs`, counted in
`upstream_request_len`; the old `connection_close` field is gone). A client's own `Connection` header
was already stripped by the shared hop-by-hop list, so exactly one such line reaches the upstream.
The bounds are a `Copy` struct `ReverseBounds` (`reverse.rs`) carried on `ReverseProxyCtx`; the
production value `ReverseBounds::PRODUCTION` is set in one line in `handle_connection` (`server.rs`):

| What | Bound | Source |
|---|---|---|
| DNS resolution of the upstream host, then the TCP connect | **outside the exchange deadline (R4-A-IN-05, deferred).** `check_host` resolves with `tokio::net::lookup_host`, which has no timeout of its own (only the OS resolver's), and `connect_to_resolved` tries each resolved address in turn with the 30 s connect timeout per address. A name that resolves to N black-holed addresses holds a request for up to N x 30 s plus resolver time, then up to 30 s of TLS handshake, on the forward, reverse and session paths alike. Key safety does not depend on it: the session deadline is re-checked with `deadline_passed` immediately before the key is injected, so a slow connect cannot carry an expired key; shutdown cancels the task | `check_host` `crates/nono-proxy/src/filter.rs` (`lookup_host`), `connect_to_resolved` `reverse.rs`, `connect_upstream`, re-check `deadline_passed` (`credential.rs`) in `handle_reverse_proxy` (`reverse.rs`) |
| Upstream TLS handshake | the connect timeout, 30 s; expiry is a 502 with the fixed text "TLS handshake timed out" | `UPSTREAM_CONNECT_TIMEOUT` `reverse.rs`, `connect_upstream_tls` |
| Upstream request write (head, then body in 64 KiB chunks) | the exchange deadline. Since plan 126.1-51 (R4-A-WR-01) `send_upstream_request` returns a `WriteOutcome` (`Written`, `Failed`, `TimedOut`) and never propagates a write error; the single send path of all three reverse handlers, `write_upstream_or_deny`, closes the upstream and turns `Failed` or `TimedOut` into a 502 and ONE `UpstreamConnectFailed` audit event (since plan 126.1-91 it is handed the site's exchange guard and disarms it first, so the denial is the only record; row "Every other upstream-contacted exchange record" below) with the fixed reason "upstream request write failed" or "upstream request write timed out". The upstream's early response to a failed write is not read or relayed (T-126.1-222, accepted). **Since plan 126.1-64 (R5-A-IN-01) the 502 itself is written under `DENY_WRITE_BOUND` = 5 s**, the forward path's bound, so a client that never reads cannot pin the task on the denial; `deny_upstream_write` audits first, then writes the 502 under the bound and always returns `Ok` (a write error logs only its `io::ErrorKind`). Test `reverse_upstream_write_denial_bounded` (against a stalled client: returns after at least the bound, exactly one `UpstreamConnectFailed`; without the bound it ran 6.34 s and failed). **Evidence, by handler:** `handle_reverse_proxy` is driven end to end (`reverse_upstream_write_error_audited`); for the two SPIFFE handlers, which cannot be driven end to end, the write-failure audit is backed by **code reading + structural secondary guard**: `reverse_every_upstream_send_goes_through_helper` (since plan 126.1-64 it also discovers every binding derived from `connect_upstream(` and fails on a direct `write_all`/`write`/`flush`/`write_buf`/`write_all_buf`/`write_vectored` or a `(&mut <binding>` call on it; two in-memory probes per handler prove it can fail). It cannot see a write made through another function that takes `&mut tls_stream` | `send_upstream_request`, `write_upstream_or_deny`, `deny_upstream_write`, `WriteOutcome`, `UPSTREAM_WRITE_FAILED_REASON` / `UPSTREAM_WRITE_TIMED_OUT_REASON`, `server::DENY_WRITE_BOUND` |
| Each upstream read | idle timeout 300 s | `REVERSE_UPSTREAM_IDLE_TIMEOUT` |
| The whole exchange, and each client write | one absolute deadline, 3600 s, and on a session route no later than the agent key's remaining TTL | `REVERSE_RESPONSE_DEADLINE`, `ReverseBounds::start_exchange`, `relay_response_streaming` |
| Capture route (buffered response) | min(30 s `CAPTURE_READ_TIMEOUT`, idle) per read, and the overall deadline; denial is 502 `CaptureBufferOrRewriteFailed` | `read_capped_response` |
| Capture route: the client write of the rewritten body (plan 126.1-64, R5-A-WR-03; plan 126.1-80, R6-A-WR-01) | the exchange deadline. The audit records that the upstream was contacted and a token captured, not that the client received the response. **Since plan 126.1-80 the single `log_allowed` with the route's `capture_context` is EMITTED BEFORE the release** (record-first), so every outcome of the client write, including CANCELLATION by a proxy shutdown that drops the handler future mid-write, leaves exactly one record; the `timeout_at` match only notes the arm (`ClientWriteArm`) and debug-logs. **Withdrawn (R6-A-WR-01):** the plan-64 placement, which built the record before the write but emitted it after, so a shutdown during a stalled client write dropped the only record of an exchange that used the credential | `relay_response_with_capture`, `ClientWriteArm`; tests `capture_relay_client_reset_audited_once`, `capture_relay_client_deadline_audited_once`, `capture_audit_survives_shutdown` (stalled client, `select!` against a shutdown fired at 500 ms: the shutdown branch wins, arm delta `[0, 0, 0]`, exactly one Allow with `capture_context`, no real token in the record), `capture_audit_exactly_once_on_written` |
| Every other upstream-contacted exchange record (plan 126.1-80, R6-A-WR-01; re-anchored by plan 126.1-91, R7-A-WR-01) | **record-first or drop guard, at every site.** CONNECT (`handle_connect`) and the external tunnel (`handle_external_proxy`) emit `log_allowed` BEFORE `send_response(stream, 200, ..)`. The three reverse streaming handlers (`handle_reverse_proxy`, `handle_spiffe_route`, `handle_spiffe_assertion_credential`) and forward HTTP (`server::handle_forward_http`), whose status is known only at the first chunk, record through `AuditOnDrop` (`reverse.rs`), which holds that site's own audit call (the SPIFFE sites keep `log_l7_request` with their `spiffe_context`; the reverse site keeps `log_reverse_proxy` with its `audit_path`, `None` on a session route, section 4) and emits exactly once from `Drop` with the status `relay_response_streaming` wrote at the first chunk (`STREAMING_STATUS_UNSEEN` = 502 if no first chunk arrived): on completion, on every early return and on cancellation. **Since plan 126.1-91 the guard is built BEFORE the site's first upstream request write** (after `start_exchange` in the reverse relays; just before the timed `write_upstream_request` in forward HTTP) and is handed to that write, so a cancellation at any await from the credential-bearing head write onward records the exchange once, with 502 if no first chunk was seen. **Withdrawn (R7-A-WR-01):** the plan-80 placement "the guard is built right after the upstream contact", which in fact came after the upstream write, so a cancellation during the write left no record. **Denials disarm the guard:** `AuditOnDrop::disarm` is the only way to suppress its record and is called only immediately before a site emits its own record. `write_upstream_or_deny` takes `&mut AuditOnDrop<F>` and disarms before `deny_upstream_write`; `handle_forward_http` disarms before `deny_forward_upstream`. So a failed or timed-out write is ONE `UpstreamConnectFailed` denial and no allow. **The capture relay** (`relay_response_with_capture`, now `pub(crate)`) takes the caller's guard: every step-1-to-8 deny disarms it before `log_denied`, and step 10 disarms it, then emits the full `log_allowed` with `capture_context` before the release. A capture exchange cancelled during the buffered upstream read therefore records once: on the reverse route the guard's `log_allowed` with the route id and no `capture_context`; on a SPIFFE route the site's `log_l7_request` with its `spiffe_context` and status 502 (the SPIFFE relays hand their own guard to `relay_capture_if_declared`) | `AuditOnDrop`, `AuditOnDrop::disarm`, `STREAMING_STATUS_UNSEEN`, `EXCHANGE_RECORD_SITES` (8 rows since plan 91: plan 80's 7 plus `handle_reverse_proxy` / `log_allowed(`; 5 `DropGuard`, 1 `GuardHandoff`, 2 `RecordFirst`); tests `streaming_audit_on_cancel` (the real `handle_reverse_proxy` against a trickling TLS upstream, cancelled at 1.5 s: one Allow, status 200), `streaming_audit_exactly_once_on_complete`, `spiffe_streaming_audit_keeps_context` (the guard plus the real relay with `handle_spiffe_route`'s closure shape, and a structural read of BOTH production SPIFFE handlers: they cannot be driven end to end without SPIRE), `forward_http_audit_on_cancel` (a real proxy and `ProxyHandle::shutdown`), `connect_audit_when_200_fails`, `connect_audit_when_200_cancelled`, `external_audit_when_200_fails`, `external_audit_when_200_cancelled`; since plan 91 `cancel_during_upstream_write` (a TLS upstream that never reads, a 16 MiB body, cancelled at 300 ms: exactly one Allow, status 502), `cancel_during_upstream_write_forward` (`server.rs`; exactly one Allow, status 502), `capture_cancel_during_upstream_read` (one Allow, route `svc`, no `capture_context`), `failed_write_records_once` (one denial, no allow), `capture_deny_records_once` (one `CaptureBufferOrRewriteFailed`); secondary discovery guard `every_exchange_record_is_classified` (every word-bounded `log_allowed(` / `log_reverse_proxy(` / `log_l7_request(` in the four proxy files must be a classified row obeying its class rule). Since plan 91 its `DropGuard` rule requires the guard, then its audit call, then the end of its closure, then the site's FIRST `upstream_write` anchor (`write_upstream_or_deny(` in the three reverse relays, `write_upstream_request(&mut upstream` in forward HTTP), then the relay, in that order, and a `write_upstream_or_deny(` call must be handed `&mut audit_guard,`; the `GuardHandoff` rule requires the relay's `guard: &mut AuditOnDrop<F>` parameter, `read_capped_response(` before the record before the release, and its own `guard.disarm();` before each `log_denied(` and the record (`classifier_guard_before_upstream_write`; `classifier_red_on_round7_ordering`, in which the round-7 ordering is rejected by the new rule and accepted by the old; `classifier_capture_guard_before_read`). Perturbations P1 to P6 of plan 80; P1 to P5 of plan 91, each RED. **Remaining cancel windows, outside this class:** the external path while draining the enterprise proxy's response headers (before its `log_allowed`; unchanged by plan 91), and the token-endpoint contacts that precede an exchange (`managed_auth.acquire`, `spiffe_assertion.cache.get_or_refresh()`), which are not exchange records (section 8). The discovery test scans four files and does not follow an aliased import (`use audit::log_allowed as la;`) |

`start_exchange` computes the deadline with `checked_add` (an overflow refuses the exchange) and takes
the key's remaining TTL from `credential_store.seconds_until`, the same source the body-read deadline
uses. On expiry or a client write error the loop breaks, the status seen so far is audited and the
connection ends (before this plan a client write error on the reverse path propagated without an audit
event). **Consumer-visible:** a reverse or session-route client sees the connection end when the
upstream sends nothing for 300 s, when an exchange exceeds 3600 s, or, on a session route, when the
key's TTL runs out mid-exchange. Long SSE or LLM streams below those bounds are unaffected; the sizing
of the two bounds is an accepted risk (T-126.1-168) and was not measured against the real services.
**Residuals:** (a) the TTL cap has whole-second granularity (`seconds_until`), so it can exceed the
true remaining TTL by under 1 s; (b) the `send_error` calls on capture-DENY paths (a body that is not
JSON, too large, or not rewritable) are small client writes with no bound of their own (only the
buffered body release is under the deadline; the reverse upstream-write 502 is bounded since plan
126.1-64, first rows above); (c) no
end-to-end test drives a started `ProxyHandle` with a shortened reverse bound (the session FQDN
cannot be loopback), so the production wiring is covered by reading, not by a test; (d) DNS
resolution and the sequential per-address connects are not under any exchange bound (first table row).
Wrapping `check_host` and `connect_upstream` in one timeout was not done: in each reverse handler the two
are separated by the request-body read (which has its own deadline and answers 408) and the capture
request-body resolution, and the rate-limit gate sits just before `check_host` in an order pinned by
`reverse_handlers_rate_limit_after_gate_before_check_host` (forward-path gate < rate limit <
`check_host`). One wrap around the sequence would also bound the body read and change its response, so
the steps would have to move; that is not cheap and is deferred (`deferred-items.md` "From plan
126.1-53"). Tests:
`reverse_close_every_route_sends_connection_close`, `reverse_close_tls_handshake_bounded`,
`reverse_close_upstream_write_bounded` (now exactly one event with the timed-out reason),
`reverse_upstream_write_error_audited` (an upstream that resets after the head: 502, exactly one
`UpstreamConnectFailed` "upstream request write failed"), secondary structural guard
`reverse_every_upstream_send_goes_through_helper` (exactly one production `send_upstream_request` call,
inside the helper, and each of the three handlers calls the helper), `reverse_close_trickle_deadline`,
`reverse_close_idle_bound_ends_stalled_response`, `reverse_close_capture_bounded`,
`reverse_close_capture_trickle_deadline`, `reverse_close_exchange_window_is_capped_and_checked`,
`session_route_keepalive_upstream_closes_at_idle`, `session_route_deadline_capped_at_key_ttl`,
`session_route_keepalive_state_dropped_after_shutdown`.

**Head handling: a truncated head is refused, nominated headers are dropped by one function, head
buffers zeroize (plan 126.1-39; R3-A-IN-01, R3-A-IN-02, R3-A-IN-03).** `read_request_head`
(`server.rs`) returns `RequestHead::Truncated(mode)` when the connection reaches EOF
before the blank line that ends the header block, and when the request line has no terminator;
`handle_connection` audits `MalformedRequest`, answers `400` with `Connection: close` through
`reject_and_drain` (harmless after EOF) and forwards nothing. This replaces the earlier residual that
such a head was treated as complete. Tests: `head_truncated_kinds`, `head_truncated_refused` (live
proxy, half-close, exactly one `MalformedRequest`, zero upstream accepts and bytes),
`head_complete_still_ok`. Headers named in the client's `Connection` header
(`http_headers::connection_nominated_names`, `http_headers.rs`: comma lists, optional whitespace,
case, empty items, several `Connection` lines) are dropped by ONE function used by the forward path
and by the reverse `filter_headers` (`reverse.rs`) on every route; a session route keeps its
allowlist on top. Nominations only ever drop client headers: the proxy-written `Host`,
`Content-Length`, injected credential header and `Connection` are added afterwards, so a client cannot
nominate them away. Reverse routes that are not session routes therefore no longer forward headers
named in the client's `Connection` header. Tests: `connection_nominated_names_unit`,
`header_pin_nomination_never_removes_proxy_owned`, `header_pin_reverse_drops_nominated`. The
request-line buffer, the header-block buffer and the read-ahead copy are `Zeroizing<Vec<u8>>`
allocated at their caps (`REQUEST_LINE_BUF_CAP` = `MAX_REQUEST_LINE + 1`;
`HEADER_BLOCK_BUF_CAP` = `MAX_HEADER_SIZE + 3`; `read_ahead_copy`), so they never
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
`publish-crates` and `update-homebrew-core` follow `build`). Since plan 126.1-53 (R4-A-IN-06) the
script checks EVERY package the release job builds: `nono-sandbox-cli` and `nono-shell-broker`
(`release.yml` builds both with `-p`). For each package it runs `cargo tree -p <package> -e
normal,build,features` with `--target all` and with `--target x86_64-pc-windows-msvc`, each for the
default feature set and for every non-test feature of that package (enumerated from `cargo metadata`
with `jq`; the test-only features `test-trust-overrides` and `layer-fault-injection` are skipped). For
`nono-sandbox-cli` the proxy must be present (`-i nono-sandbox-proxy`; absence is blindness and fails)
and `test-support` must not appear. For `nono-shell-broker` the proxy may be absent (it has no proxy
dependency today), the graph must name `nono-shell-broker` itself (an empty graph fails, so the check
cannot go blind), and no `nono-sandbox-proxy` line may carry `test-support`; since plan 126.1-65
(R5-A-IN-02) that detection is one `grep -qE 'nono-sandbox-proxy.*test-support'` over the graph with no
pipe, so `pipefail` plus an early-exiting `grep -q` can no longer turn a detection into a pass
(perturbation: a `test-support` proxy dependency added to the broker made the script exit 1). A new test-only feature
must be added to the skip list in the script and the `Cargo.toml` comment. Validated locally only
(plan 126.1-43: exit 0 on the tree, exit 1 with a deliberate `test-support` edge in
`crates/nono-cli/Cargo.toml`; plan 126.1-53: exit 1 with a `test-support` proxy dependency added to the
broker, exit 0 after its removal); it has not run on the CI runners.

**Network egress outside the proxy.** With an active proxy, nono sets the capability network mode to
`ProxyOnly { port }` (`proxy_runtime.rs`). On Windows that mode is enforced by the existing WFP
backend selection (`select_network_backend`, `crates/nono-cli/src/exec_strategy_windows/network.rs`). That enforcement
is not part of this phase and no phase 126.1 test exercises it.

---

## 4. Receipt and records

**Enforcement receipt.** `schema_version = 2` (`RECEIPT_SCHEMA_VERSION`, `crates/nono/src/receipt.rs`)
with 14 census rows; `LayerId::AgentKeyInjection` is the 14th (`receipt.rs`). The row is
`Confirmed` for a launched agent session only when the proxy has a bound port and every `inject_on`
route was actually installed (`agent_key_confirmed_from`, `launch.rs`; tests
`agent_census_confirmed_needs_enforcing_facts`, `agent_key_injection_e2e_confirmed_schema2_with_14_rows`).
It is `Unconfirmed` for a refused mint, for a session refused after the mint, and for any pre-gate
refusal of an agent session (`census_for_pre_gate_refusal`, `launch.rs`,
`agent_census_pre_gate_rows_never_not_applicable`): an agent refusal receipt never reports the session
as non-agent. It is `NotApplicable` only for a non-agent session
(`agent_key_injection_e2e_non_agent_session_is_not_applicable`).

**`pid = 0` (D-07; sharpened by plan 126.1-30).** `pid = 0` means no process was ever created. It
occurs only on a `Refused` receipt (`EnforcementReceipt::pid`, `receipt.rs`; producers `build_unspawned_refusal_receipt`,
`launch.rs`, and `build_unspawned_refusal_receipt_after_mint`). Every refusal AFTER `CreateProcess`
carries the child's real non-zero `pid` and its `token_arm` (section 1, `refuse_spawned_child`), and
there is exactly one `Refused` record per session. The invariant is enforced by
a test-only check (`receipt_pid_invariant_holds`, `launch.rs`, `cfg(test)`), not by a runtime guard.
Liam's `validate_startup` checks `pid` before `outcome`, so a refused receipt surfaces there as a `pid`
error. This is harmless because Liam is never launched on a refused session.

**`AgentSessionRecord`** (`receipt.rs`, `schema_version = 1`, `AGENT_RECORD_SCHEMA_VERSION`,
`receipt.rs`; 11 fields, `deny_unknown_fields`): `schema_version`, `session_id`, `agent_id`,
`purpose`, `key_id` (lowercase UUID string), `key_expires_at_unix`, `injected_on`, `direct_gateway`
(true only when `inject_on` contains `gateway`), `profile_version`, `proxy_port`,
`written_at_unix` (supervisor clock). Validated against Liam's vendored
`contracts/agent-record.schema.json` (`crates/nono-cli/tests/agent_record_schema.rs`;
`agent_record_e2e_values_equal_exchange_response_and_profile`).

**`SessionEndRecord`** (`receipt.rs`, `END_RECORD_SCHEMA_VERSION`, `receipt.rs`,
`schema_version = 1`): `schema_version`, `session_id`, `key_id`, `key_revoked`, `ended_at_unix`.

**When each file exists** (all under `%PROGRAMDATA%\nono\receipts\<sid>\`):

| Situation | `.receipt.json` | `.agent.json` | `.end.json` | Chained `<sid>.jsonl` record |
|---|---|---|---|---|
| Allowlist or profile validation refused (before step 2) | no | no | no | no |
| Mint refused (step 3) | yes, `Refused`, `pid = 0` | no | no | yes, `Refused` |
| Refused after mint, before the gate (proxy start failure, non-UTF-8 record path, any error before the spawn, unmeasured token arm) | yes, `Refused`, `pid = 0`, `AgentKeyInjection` row `Unconfirmed` (every live row `Unconfirmed`, null handles) | no | yes | yes, `Refused` |
| Refused at or after the gate (a gate layer, projection write/grant/verify failure, job assignment, resource limit, the chain-file hold `ChainHold` (plan 126.1-52; R5-C-IN-05), missing record hold, resume failure, attestation `Err`, failed `Ran` write) | yes, rewritten as `Refused` with the real `pid` and `token_arm` (when the first rewrite fails and no projection exists, the `Refused` bytes are written directly with CREATE_NEW, plan 126.1-66) | no (removed by the bounded removal if written; the held rows below) | yes | yes, ONE corrective `Refused` (real `pid`) after the `Ran` record, if one was written |
| Refused at or after the gate while a third party holds `.agent.json` (plan 126.1-66, R5-C-WR-01) | as the row above | no: the same bounded removal as `.receipt.json` (`remove_stale_projection_bounded`, 5 attempts 50 ms apart); if it survives, `projection_stale` is set, one `nono_security` warning is logged and the revoke guard removes it at finish | yes | as the row above |
| Refused at or after the gate while a third party holds `.receipt.json` and releases it within the bounded retries at reconcile (plan 126.1-66, R5-C-IN-02) | yes, `Refused`: once the bounded removal wins, the `Refused` projection is written into the freed name (CREATE_NEW, final DACL; it hashes to the last chain record's `leaf_hash`) | no | yes | yes, ONE corrective `Refused`, last |
| The same, but held past the reconcile retries and released before finish (plan 126.1-66) | yes, `Refused`: the `Refused` bytes are stored on the session and the guard writes the STORED `Refused` projection at finish after its bounded removal wins (no second chain record) | no | yes | yes, ONE corrective `Refused`, last |
| Launched and ran | yes, `Ran` | yes | yes, after the child exits | yes, `Ran` |
| Supervisor hard-killed while running | yes | yes | no | yes |
| Pre-gate or unspawned `Refused` chain write failed (no `Ran` record exists) | no | no | yes, if that write succeeds | no |
| Post-spawn corrective `Refused` chain write failed after the gate chained `Ran` (plan 126.1-41) | no (the `Ran` projection is removed) | no (deleted) | yes | the earlier `Ran` record stays last and is false (the child never ran); the guard's fallback adds a `Refused` record with the real `pid` only if the sink works at finish |
| Refused at or after the gate while a third party (AV/EDR scanner, same-user reader) holds `.receipt.json` or `.agent.json` open past every retry and past finish (plans 126.1-52, -66; the accepted residual T-126.1-224) | a held `.receipt.json` is STALE: still the `Ran` bytes, and it fails the validity rule below; otherwise `Refused` | a held `.agent.json` survives (the agent record of a session that did not run); otherwise no | yes | yes, ONE corrective `Refused` record, last |
| Agent session on a sink that is not hardened (plan 126.1-46) | no | no | no | no (refused at step 2, before the mint) |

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
`emit_enforcement_receipt_bytes` (`launch.rs`) returns bytes only when the chain write succeeded.
The launch is refused with the `EnforcementReceiptEmitter` layer, and no `.receipt.json` or
`.agent.json` is written. Tests: `agent_receipt_fail_chain_write_refuses_agent`,
`agent_receipt_fail_non_agent_posture_unchanged`.

Sources: `prepare_agent_launch` (`agent_session.rs`), `emit_unspawned_refusal_receipt_in`,
`emit_unspawned_refusal_receipt_after_mint`, `emit_pre_gate_refusal_receipt_in` (`launch.rs`),
`reconcile_agent_projections` (`launch.rs`), tests `agent_refusal_e2e_http_500` and the eight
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

**What `nono receipt verify` proves (plan 126.1-62, R5-B-WR-03; Windows).** Session ids are NOT secret
from other local users: anyone who can list `C:\ProgramData\nono\receipts` sees every `<sid>.jsonl`, and
Users hold FILE_ADD_FILE there by design. So a segment is never trusted because of its name. Each
segment is opened ONCE without following a reparse point (`read_segment_with_provenance`; a reparse
point is foreign); its owner and DACL are read through that handle and classified
(`classify_segment_sddl`) BEFORE any byte is read; only then are its bytes read through the SAME handle,
parsed strictly (`parse_segment_text`; a parse error names the line, the serde category and the column,
never serde's Display, which can echo a value) and chain-checked. Classes: **protected** (the exact
chain-file shape, `check_chain_file_shape`, with the writer SID taken from the file's single
non-SYSTEM/Administrators/OWNER RIGHTS ACE); **legacy** (written before plan 126.1-45: no `P` flag,
every ACE inherited, at least one ACE, owner not SYSTEM or Administrators; operator default "pre-plan-45
segments get the LEGACY verdict") with the distinct verdict `LEGACY (unprotected segment: chain checked,
provenance limited to the owner)`, which passes; and **foreign**, whose records are not read. Across one
session: the broker segment must name the primary's writer; protected and legacy segments may not be
mixed and legacy segments must share one owner; a broker segment is EXPECTED only when the LAST primary
record is `Ran` with token arm `BrokerLaunch` or `BrokerLaunchNoPty` (`expected_broker_arm`; decided from
a primary that passed its own checks, no receipt-schema change); an unexpected broker segment fails; an
expected one that is absent fails (operator default, fail-closed; the compatibility note in section 8
gives the measured effect on this host's history). The verdicts are fixed texts (section 5).

**Round 7 (plan 126.1-78; R6-B-CR-01 verify half, R6-B-IN-06, deferred 71 #20).**
- **The segment's mandatory label.** `read_segment_with_provenance` now reads every label ACE through
  the same no-follow handle (`nono::mandatory_label_aces_of_file`), after the reparse check and BEFORE the
  owner/DACL classification; any label ACE below Medium (`SEGMENT_MIN_LABEL_RID` = 0x2000) is
  `FAILED (foreign: the segment carries a mandatory label below Medium (written by a low-integrity
  process))` and its records are not read; a label read error makes the segment unreadable (FAILED).
  A file a Low-IL process creates carries a Low label, which no Medium or elevated writer produces.
  **Proven end to end, live, non-elevated** (`verify_e2e_low_il_planted_broker_segment`): a real Low-IL
  child (`create_low_integrity_primary_token`, `CreateProcessAsUserW`) plants a broker segment in the
  EXACT protected chain-file shape with a valid chain beside a genuine primary, on the `legacy_real`
  shape under the pre-round-7 Low label, and verify rejects it, verbatim:
  `verify_e2e create_succeeded=true planted_label_rid=0x1000 planted_shape_ok=true primary_verdict=verified broker_verdict=FAILED (foreign: the segment carries a mandatory label below Medium (written by a low-integrity process)): ... verified=false provenance="failed" child_exit=0`;
  the Medium control row printed `verified=true`. With the label check removed (perturbation P5 of plan
  78) the same forgery printed `broker_verdict=verified verified=true`. So the forgery of R6-B-CR-01 is
  rejected by verify (below Medium), independent of the W6 refusal and of the Medium guard. Unit tests
  `verify_low_label_segment_foreign`, `verify_low_label_control`, `verify_low_label_broker_segment`.
- **Per-record rules** (after the chain verifies): every record must name the segment's own session
  (`receipt.session_id`), every record in `<sid>.broker.jsonl` must be `EntryPath::Broker` and no record in
  `<sid>.jsonl` may be. A violation is `FAILED (foreign record: a record names another session)` or
  `FAILED (foreign record: a record's entry path does not match the segment kind)`, with the detail
  `<n> of <m> record(s) break this rule; the chain itself is intact, and no record content is printed`
  (`record_rule_violation`, `SegmentState::ForeignRecord`; tests `verify_record_names_other_session`,
  `verify_broker_record_entry_path`). Consequence: a segment written under the broker's `unknown-session`
  filename fallback now FAILS (its records carry the raw session id), fail-closed and consumer-visible.
- **The sink's own verdict** (plan 78; reworked by plan 126.1-90, below): the human output prints a
  `sink:` line (`sink: Hardened`, `sink: Legacy (<LegacyReason text>)` or
  `sink: unclassified (<detail>)`), and the JSON carries `sink_shape` (`Hardened` | `Legacy` |
  `unclassified`) and `sink_reason` (the reason text; on a Hardened sink `the sink is in the hardened
  shape`). On a Legacy sink every verified segment's provenance, per segment and top level, is
  `legacy-sink`, never `protected`, legacy segments included; `legacy-unprotected` and `protected` occur
  only on a Hardened sink. Tests `verify_reports_sink_hardened`, `verify_reports_sink_legacy`,
  `verify_sink_unclassified`; perturbation P4 of plan 78. **Withdrawn (plan 126.1-90, R7-B-WR-01):** the
  plan-78 wording "`SinkStatus::of`, through `held_sink_verdict_unhinted`, holds dropped before the
  segments are read", and the claim that on a sink that is NOT Hardened "(Legacy or unclassified)" every
  verified segment is `legacy-sink`: an unclassified sink now FAILS and no segment is read from it, and
  the holds are kept across every read.

**Round 8: what verify's exit code and sink verdict mean (plan 126.1-90, R7-B-WR-01, R7-B-WR-02,
R7-B-IN-04; plan 126.1-97, R7-C-IN-06; Windows).**
- **Reads through the held sink.** `build_verify_report` holds the sink and its parent
  (`held_sink_status`, through `held_sink_verdict_unhinted`) and keeps the holds alive across every
  segment read; each segment path is joined onto the held, verified long-form path. Each segment name
  is probed WITHOUT following a link (`probe_session_segments`, `probe_segment_path`:
  `nono::open_file_no_follow` with `FILE_READ_ATTRIBUTES`; NotFound means absent). A reparse point is
  `FAILED (foreign: the segment is a reparse point)` and a directory is
  `FAILED (foreign: the segment is a directory, not a regular file)`; neither is read. A planted link
  inside a hardened sink inherits only SYSTEM and Administrators, so the probe is denied; its reason is
  then taken from the held sink's LISTING (`entry_is_reparse_point`, which never opens the entry), and the
  segment is FAILED either way. Any other probe error is `FAILED` with the error. `Path::is_file`, which
  follows links, is not used on Windows.
- **An unclassified sink FAILS and nothing is read from it.** When the sink cannot be held and
  classified (a reparse point at any component, an unreadable descriptor, ...), `unclassified_sink_report`
  reports one primary line, `FAILED (not read: the sink could not be held and classified)`, with the
  detail `no segment was opened: a path whose sink verdict could not be read is never read through`, and
  the Result line `Result: FAILED — the sink could not be held and classified (<detail>); no segment was
  read.` Tests `verify_sink_unclassified`, `verify_intermediate_junction_unclassified` (perturbation P2
  of plan 90: with the probe following the junction, the segment behind it read `verified`).
- **The exit code** (`verify_exit_decision`, through `SinkVerdict::verify_exit_code`):
  - **0** only when every expected segment verified (a `LEGACY` segment counts as verified) AND the sink
    is Hardened;
  - **2** when every segment verified but the sink is Legacy: `NonoError::ActionRequired` with expected
    `a Hardened receipt sink`, actual `Legacy (<reason>)` and `resolve_via` the sink-hint pointer
    (`SINK_HINT_POINTER`, which points at section 6.4 "Receipt sink"). The JSON reads `verified: true`,
    `sink_hardened: false`, `provenance: legacy-sink`, and the human Result line reads
    `Result: verified, but the sink is not hardened (exit 2): chain intact (keyless hash chain, D-25;
    this does not prove who wrote it); the sink is not Hardened, so <reason> — a principal it names could
    have replaced or removed segments.`;
  - **1** for anything that did not verify, an unclassified sink included (`NonoError::Snapshot`,
    `receipt verification failed for session <id>`).

  The report is printed first in every case. `nono receipt verify -h` / `--help` documents the codes in
  an `EXIT CODES` block (`RECEIPT_VERIFY_AFTER_HELP`, `cli.rs`; test `verify_help_documents_exit_codes`,
  perturbation P6 of plan 97), verbatim: `0  verified on a Hardened receipt sink`,
  `1  verification failed, or the receipt sink could not be classified`,
  `2  the chain verified, but the receipt sink is not Hardened`, and then "2 is also clap's usage-error
  code, so automation must key on the JSON `sink_hardened` field (--json), not on the exit code alone."
  **Consumers key on `sink_hardened` plus the exit code, never on `verified` alone, and never on the
  exit code alone** (2 is also what clap returns for a usage error). Tests `verify_legacy_sink_exit_two`,
  `verify_hardened_exit_zero`, `segments_probe_no_follow`; perturbations P1 to P3 of plan 90 (P3:
  `return Ok(())` on a Legacy pass gave `expected ActionRequired (exit 2), got Ok(())`). The rejected
  alternative was a `--allow-legacy-sink` flag.
- **The verify-time sink verdict is ACCOUNT-INDEPENDENT** (`HeldVerdict::verify_verdict`, one pure path
  `verify_verdict_of`, the leaf rule `classify_sink_sddl_for` with reference `None`). No account passes
  the owner rule, so **a user-owned sink never verifies Hardened, whoever runs verify, its owner
  included:** any OWNER-RIGHTS-capped sink whose owner is not SYSTEM, Administrators or TrustedInstaller
  is `Legacy(ForeignOwner)` for every verifier. The reason is plan 54's premise 3: the owner may hold a
  WRITE_DAC handle from before the cap, so a user B who owns a capped sink can replace a victim's
  segment with a chain-valid one of B's, which a writer-relative rule would call Hardened. A failing
  ancestor takes priority over a ForeignOwner leaf (`UntrustedAncestor`); a `Descriptor` or `Label` leaf
  keeps its own reason. The writer and guard path's verdict (`HeldVerdict::verdict`) is unchanged and
  stays relative to the current user (section 1, section 6.4). Only a sink owned by SYSTEM,
  Administrators or TrustedInstaller can verify Hardened. **This host's real sink verifies Hardened**
  because the setup block's `takeown /A` made Administrators its owner (read-only `icacls` of 2026-10-27,
  plan 90: `O:BAD:PAI(A;;0x1200af;;;BU)(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)`, label Medium `NW`); the
  read-only operator row `verify_real_sink_hardened_readonly` (`#[ignore]`) checks it and was not run by
  the executor. Tests `verify_user_owned_sink_is_legacy_for_every_verifier` (perturbations P4 and P4b of
  plan 90: passing the injected verifier's SID or the writer's SID instead of `None` made the user-owned
  sink read `Hardened`), `verify_user_owned_sink_untrusted_chain`,
  `verify_admin_owned_sink_hardened_for_every_verifier`, `writer_path_unchanged`,
  `verify_owner_seam_scoped_to_verify`. The two test seams (`verifier_sid_seam`,
  `verify_trusted_owner_seam`) are `#[cfg(test)]` and thread-local, with no feature flag or environment
  switch; the second changes only the verify verdict.
- **New JSON fields:** `sink_hardened` (the verify-time verdict is Hardened), `sink_owner_sid` (the held
  sink's owner SID, `null` when the sink was not held) and `session_writer_sid` (the primary segment's
  protected writer or legacy owner, else the broker segment's, else `null`). `sink_owner_sid` and
  `session_writer_sid` are **information only**: neither affects the verdict.
- **`show` and `list` (plan 126.1-90, R7-B-IN-04).** On Windows `nono receipt show` holds the sink,
  probes each segment name no-follow under the held path (`shown_segments`) and loads it through
  `read_segment_with_provenance`, the reader verify uses. The human output (`show_lines`) prints
  `provenance: protected (writer <sid>)` or `provenance: legacy (owner <sid>)` before a segment's
  records, or `FOREIGN: not shown (<reason>)` INSTEAD of them; in `--json` (`show_json`) each segment has
  a `provenance` of `protected`, `legacy` or `foreign`, and a foreign segment has a `reason` and no
  `records`. A sink that cannot be held and classified shows nothing (an error). `list` uses the same
  no-follow probe, and each row is read through `read_listed_segment`; a link, a directory or a foreign
  descriptor is a `FOREIGN: not shown (<reason>)` row and is never read. `show` prints each segment's
  provenance, not the sink's verdict, which is `verify`'s. Tests `show_prints_provenance`,
  `show_hides_foreign_segment` (perturbation P5 of plan 90: a foreign segment's record line was printed),
  `show_refuses_link`. Off Windows `show` and `list` are unchanged.
- **Frozen pre-plan-45 segments (orchestrator addendum).** The operator's setup block freezes each
  existing record (`icacls <record> /inheritance:d`), which gives it a PROTECTED DACL of explicit copies
  of the inherited ACEs: neither the plan-62 legacy shape (unprotected, all inherited) nor the protected
  chain-file shape. `is_frozen_legacy_shape` (called from `classify_segment_sddl` only for a protected
  DACL) recognises exactly that shape: a protected DACL; an owner that is none of SY, BA, BU, OW, WD, AU,
  IU, CO; exactly 4 allow ACEs with empty flags; the multiset {(SY, FA), (BA, FA), (BU, 0x1200a9),
  (owner, FA)} each exactly once. It yields the SAME `Provenance::Legacy { owner }` as an unfrozen legacy
  segment (`LEGACY_VERDICT`, `legacy-unprotected` on a Hardened sink, `legacy-sink` otherwise), never
  `protected`; the label rule runs first and the mixed-provenance rule is unchanged (test
  `classify_frozen_legacy_table`: 3 accepted rows and 14 near-misses that stay foreign;
  `verify_frozen_legacy_segment`, `verify_frozen_legacy_low_label_foreign`,
  `verify_frozen_legacy_mixed_provenance_fails`; and, for the printed freeze line of plan 79,
  `verify_record_frozen_by_printed_block_is_legacy`). **Measured, read-only, on this host's real sink
  (plan 78 census, `nono receipt verify <id> --json` for every primary; mtimes unchanged):** before the
  rule, 379 of 421 sessions were `FAILED (foreign: 2 ACEs name a principal other than SYSTEM,
  Administrators or OWNER RIGHTS, expected exactly 1)` (340 primary-only plus 39 with a broker segment,
  the 25 MISSING-broker sessions among them) and 42 protected; after it, of 422 sessions, **0 foreign**, 43 `protected` (Hardened), 354
  `legacy-unprotected` (315 primary only, 39 primary plus broker) and the same **25** historical
  `MISSING (expected for token arm BrokerLaunchNoPty)` sessions of plan 62 (354 + 25 = 379). No session
  printed `legacy-sink`, because the real sink is Hardened.

The JSON output (`--json`) carries `verified`, a top-level `provenance` (`protected` |
`legacy-unprotected` | `legacy-sink` | `failed`), `sink_hardened`, `sink_shape`, `sink_reason`,
`sink_owner_sid`, `session_writer_sid` (the last two information only, since plan 126.1-90), the `claim`
and `provenance_note`; the note (`PROVENANCE_NOTE`) reads `provenance is checked against each segment
file's protected owner/DACL, its mandatory label and the session's writer, not against an identity
outside the sink; and it is only as strong as the sink's own verdict (on a sink that is not Hardened
every verified segment is legacy-sink)`. **What it does not prove:** a whole session planted by another
account (primary AND broker, both theirs) verifies with THEIR writer SID, which the output prints;
hard-link counts are not checked (a hard link is not a reparse point; creating one to a protected chain
file needs `FILE_WRITE_ATTRIBUTES`, which no non-trusted principal holds). **Withdrawn (plan 126.1-78):**
"`EntryPath::Broker` on broker records and the in-record `session_id` against the file name are not
checked"; both are checked now. Off Windows the chain-only verify is unchanged (D-18). Tests: `verify_protected_segment_ok`, `verify_legacy_segment_verdict`,
`verify_mixed_provenance_fails`, `verify_protected_shape_mismatch_foreign`, `verify_broker_foreign_writer`,
`verify_unexpected_broker_segment`, `verify_expected_broker_missing`,
`verify_refused_before_resume_no_broker_expected`, `verify_broker_arm_not_last_ran`,
`verify_expected_broker_present_ok`, `verify_json_reports_reasons` (no marker text in any error, the JSON
or the human lines), `verify_broker_only_session`, and the round-7 tests named above; secondary
structural guard `verify_reads_through_checked_handle` (since plan 126.1-78 it also requires the label
read through the handle, before `owner_dacl_sddl_of_file`).

**Projection-validity rule (plan 126.1-52, R4-B-WR-04).** A `.receipt.json` is valid only if
`hash_receipt_event(<.receipt.json bytes>)` equals the `leaf_hash` of the LAST record of the session's
chain (`<sid>.jsonl`). A projection that hashes to an earlier record is stale and must be ignored; the
chain's last record is authoritative. Consumers that read `NONO_RECEIPT_PATH` should apply this rule
whenever they also have the chain.

How a stale projection is avoided: a failed corrective rewrite (`rewrite_receipt_json`,
`agent_session_files.rs`, now `Result<(), ReceiptRewriteError>` with the kinds `TempNotWritten`,
`SharingViolation`, `AccessDenied`, `Other`; the temp file is removed on a rename failure) and the
no-bytes arm both fall through to `remove_stale_projection_bounded` (`launch.rs`;
`STALE_PROJECTION_ATTEMPTS` = 5, `STALE_PROJECTION_RETRY_GAP` = 50 ms; NotFound counts as removed; it
never reads or logs the file). Since plan 126.1-66 (R5-C-WR-01, R5-C-IN-02) `reconcile_agent_projections`
removes `.agent.json` through the SAME bounded removal, and when the bounded removal of a held
`.receipt.json` wins it writes the `Refused` projection into the freed name; if that write fails, or
the removal does not win, the `Refused` bytes are stored on the session
(`store_refused_projection`). A projection (receipt or agent record) still present after that sets
`projection_stale` and logs ONE fixed `nono_security` warning, quoted exactly
(`STALE_PROJECTION_WARNING`): `a stale projection (receipt or agent record) could not be removed after a
refused launch; the chain's last record is authoritative and the guard retries at finish`. At finish the
revoke guard (`retry_stale_projections`) always runs the bounded removal on `.agent.json`, and runs it on
`.receipt.json` ONLY when that projection is the stale one, that is when `Refused` bytes are stored or
no `Refused` record is chained (a blanket removal would delete a correct `Refused` projection now that a
held `.agent.json` alone sets the flag; plan 66 perturbation P5); once the receipt is gone it writes the
stored bytes. If either stale file is still present on the normal path it logs one more fixed
`nono_security` warning (`STALE_AT_FINISH_WARNING`): `a stale projection (receipt or agent record) is
still present at session end; only a projection that hashes to the chain's last record is valid`. No
second `Refused` record is chained (`refused_chained` still blocks that). The console handler runs the
same retry quietly; the panic hook skips it. Both warnings are asserted inside `capture_logs` (exactly
one line each, exactly one `nono_security` occurrence, no key id, port, `outcome` or `pid`; R5-C-IN-06),
and the held-file tests release their holder from a hook that fires after the first failed removal
attempt, not on a timer (R5-C-IN-11). A rename over a projection held without FILE_SHARE_DELETE reports
`ERROR_ACCESS_DENIED` (5) on Windows 11 build 26200, measured.

**Residual (accepted, T-126.1-224):** a projection held open by a third party PAST FINISH stays on
disk: a `.receipt.json` with the stale `Ran` bytes, or a `.agent.json` for a session that did not run.
That is the only state left without a correct `Refused` projection. A stale receipt fails the validity
rule (it hashes to the `Ran` record, not to the last `Refused` record), the two `nono_security`
warnings mark it, and `.end.json` is still written. No field was added to `.end.json` for it. Tests:
`agent_refusal_rewrite_blocked_falls_through`, `agent_refusal_none_arm_retries_delete`,
`agent_refusal_agent_json_held_falls_through`, `agent_refusal_agent_json_held_past_retries`,
`agent_refusal_refused_projection_written_after_removal`, `agent_refusal_stores_refused_bytes_when_stale`,
`agent_refusal_projection_held_past_retries_then_guard`, `guard_removes_stale_agent_json`,
`guard_writes_stored_refused_projection`, `guard_quiet_paths_unchanged`,
`agent_refusal_projection_held_forever` (the finish warning is asserted; the survivor's hash differs
from the last record's `leaf_hash` and equals the `Ran` record's),
`rewrite_receipt_json_rename_failure_cleans_temp`. `SessionDir::delete_agent_json` is gone.

**Content-free.** None of the three record types carries key material, `on_behalf_of` or hostnames
(`crates/nono-cli/tests/receipt_content_free_scan.rs`). The sentinel scan
`agent_sentinel_full_run_neither_key_in_log_files_env_or_argv` finds neither the user key nor the
agent key in tracing output, any file under the sink, the child env block or the command line.

**Session audit events carry no request path on session routes (A-WR-07, plan 126.1-17).** The
structured network audit event store records no path for a request served by an agent session route
(`handle_reverse_proxy`, `reverse.rs`, sets `audit_path` to `None` when `RouteStore::is_session_route`
(`route.rs`) holds for the service, and passes it as the `path` argument of `log_reverse_proxy`
(`crates/nono-proxy/src/audit.rs`); test `session_route_c4_audit_events_path_free`). **Corrected (plan
126.1-98, from plan 94's re-check list):** the earlier wording "`log_reverse_proxy` is passed `None` for
`is_session_route`, `audit.rs`" implied a parameter of `log_reverse_proxy`; `is_session_route` is a
`RouteStore` method that the caller in `reverse.rs` evaluates. This is **not** a global claim: events for other
traffic of the same session still record the request path. Forward HTTP to a non-injected host
(`log_l7_request`, `audit.rs`) records the inbound path, with the
phantom-token redaction and the query redacted, and a profile route that is not a session route does
the same. See section 8.

---

## 5. Refusals

Every refusal happens before a child process exists, except the gate refusals, which terminate the
suspended child before it runs. `ConfigParse` errors print as `Configuration parse error: <msg>`,
`ProfileParse` as `Profile parse error: <msg>`, `SandboxInit` as `Sandbox initialization failed: <msg>`,
`LayerAttestationFailed` as `Startup self-attestation failed for layer AgentKeyInjection: <reason>`,
`PolicyLoadFailed` as `Machine policy load failed: <reason>` (the `#[error]` strings of the `NonoError` variants `SandboxInit`, `ConfigParse`, `ProfileParse`,
`PolicyLoadFailed` and `LayerAttestationFailed`, `crates/nono/src/error.rs`). Agent-profile messages carry the prefix `agent profile: ` (`refuse`,
`profile/agent.rs`). No message embeds a run of spaces: they are single-spaced text, so a
substring match on any phrase quoted below works (plan 126.1-22; tests `agent_msg_*`).

| Condition | Message | Source |
|---|---|---|
| Agent profile or `--purpose` on Linux/macOS (D-13) | `agent sessions are Windows-only in this release` | `agent_platform_check`, `profile/agent.rs` |
| `--purpose` with a profile that has no agent block (A11) | `agent profile: --purpose requires an agent profile (the selected profile has no agent block)` | `resolve_agent_launch`, `profile/agent.rs` |
| Agent profile without `--purpose` | `agent profile: an agent profile requires --purpose <PURPOSE> (valid purposes: servicing, origination, collections, analytics, marketing, compliance-review, internal-support)` | `resolve_agent_launch`, `profile/agent.rs` |
| Agent profile with `--detached`, the internal supervisor flag, or `NONO_DETACHED_LAUNCH` set (A5), in `nono run` | `agent profile: agent sessions cannot run as a detached supervisor (--detached or NONO_DETACHED_LAUNCH); the session key lifetime is bound to the foreground supervisor` | `agent_detached_refusal`, `profile/agent.rs` |
| Foreground `nono run --detached` with `--purpose`, or with a profile that is (or cannot be proven not to be) an agent profile: refused before anything is spawned | the same message | `detach_preflight`, `app_runtime.rs` |
| Unknown purpose, wrong case, surrounding whitespace | `agent profile: unknown --purpose (valid purposes: ...)` | `resolve_agent_launch`, `profile/agent.rs` |
| Agent profile loaded by any command other than `nono run` (`shell`, `wrap`, `learn`, `proxy`) | ``profile '<name>' declares an agent block; agent sessions are only supported by `nono run` (fail-secure: not started)`` | `check_agent_block`, `profile/mod.rs` |
| Agent block in a profile that is not a local user profile: pack store, registry pack or built-in policy (B-WR-10) | ``profile '<name>' declares an agent block but was resolved from <the pack store / a registry pack / the built-in policy>; agent blocks are honoured only from a local user profile (the user profile directory or an explicit file path), because the agent block chooses where the user key is sent (fail-secure: not started)`` | `check_agent_block`, `ProfileOrigin::may_carry_agent` `profile/mod.rs` |
| `nono agent launch` with an agent profile, client side (D-14) | ``nono agent launch: profile '<name>' declares an agent block; agent sessions are only supported by `nono run` (D-14) (fail-secure: no request was sent)`` | `refuse_agent_profile`, `agent_cli.rs` |
| `nono agent launch --profile <name>` where the profile cannot be resolved (a typo, a missing file, an uninstalled registry pack): still refused, but not called an agent profile | ``Sandbox initialization failed: nono agent launch: profile '<name>' could not be resolved (<error>); it cannot be shown to declare no agent block (fail-secure: no request was sent)`` | `refuse_agent_profile`, `agent_cli.rs`; test `agent_msg_unresolved_profile_is_not_called_an_agent_profile` |
| Same agent-profile refusal, daemon side | ``error: profile '<name>' declares an agent block; agent sessions are only supported by `nono run` (D-14) (fail-secure: agent not launched)`` | `agent_profile_refusal`, `agent_daemon/control_loop.rs` |
| No active network proxy for the agent session | `Configuration parse error: agent sessions require an active network proxy with an allowlist covering the injected services` | `resolve_allowed_hosts`, `proxy_runtime.rs` |
| Empty network allowlist (strict filter required), CLI | `agent profile: agent sessions require a non-empty network allowlist; refusing to inject a key` | `validate_inject_allowlist`, `profile/agent.rs` |
| Empty network allowlist, proxy side | `Sandbox initialization failed: Failed to start proxy: Configuration error: agent sessions require a non-empty network allowlist` | `validate_session_allowlist`, `session_route.rs` |
| A profile route (or other non-session route) targets an injected service host, in any spelling or by a covering wildcard | `Sandbox initialization failed: Failed to start proxy: Configuration error: route '<prefix>' targets a session-injected service host` | `merge_session_routes`, `route.rs` |
| Unknown `agent_id` (only `liam` is known, A12) | `agent profile: agent.agent_id is not a known agent` | `validate_agent_config`, `profile/agent.rs` |
| `purpose_source` other than `launch_arg` | `agent profile: agent.purpose_source must be "launch_arg" (no other source is supported)` | `validate_agent_config`, `profile/agent.rs` |
| `key_ttl_seconds` 0 or above 86400 | `agent profile: agent.key_ttl_seconds must be between 1 and 86400` | `validate_agent_config`, `profile/agent.rs` |
| `user_key` empty, malformed, not an `env://NAME` URI, or any other scheme, including a pasted key and `keyring://`; or an `env://NAME` whose name is in `TEMPLATE_ENV_NAMES` (plan 126.1-47, R4-B-IN-05) or in `SINK_ENV_NAMES` (plan 126.1-68, R5-C-IN-08), compared ASCII case-insensitively (section 2); the value is never shown, nor the name | `agent profile: agent.user_key must be a credential URI using one of: env:// (the value is not shown)` | `user_key_refusal`, `validate_user_key` (`profile/agent.rs`), `TEMPLATE_ENV_NAMES`, `SINK_ENV_NAMES` (`profile/mod.rs`; the file of the first two corrected by plan 126.1-98); tests `agent_user_key_scheme_allowlist`, `agent_user_key_template_env_refused`, `agent_user_key_sink_env_refused` |
| Empty `inject_on` | `agent profile: agent.inject_on must name at least one service` | `validate_agent_config`, `profile/agent.rs` |
| `inject_on` or `services` key outside gateway/hometown/olive | `agent profile: agent.inject_on contains a service outside {gateway, hometown, olive}` / `agent profile: agent.services contains a key outside {gateway, hometown, olive}` | `validate_agent_config`, `profile/agent.rs` |
| Services value is a wildcard, IP literal or not a plain domain | `agent profile: agent.services.<svc> must be a concrete domain, not a wildcard` / `... must be a plain domain name, not an IP literal` / `... is not a plain domain name (<class>)` | `normalize_service_fqdn` (called from `validate_agent_config`), `profile/agent.rs` |
| No `agent.services.gateway` (A6) | `agent profile: agent.services.gateway is required (the exchange endpoint is derived from it)` | `validate_agent_config`, `profile/agent.rs` |
| `inject_on` service with no `services` entry | `agent profile: agent.inject_on names '<svc>' but agent.services has no entry for it` | `validate_agent_config`, `profile/agent.rs` |
| Injected FQDN not on the network allowlist, **including `gateway` when it is in `inject_on`** (B-IN-03) | `agent profile: agent.services.<svc> (<fqdn>) is not on the network allowlist; refusing to inject a key` | `validate_inject_allowlist`, `profile/agent.rs`; tests `agent_profile_allowlist_gateway_in_inject_on_checked`, `agent_profile_allowlist_gateway_not_in_inject_on_unchecked` |
| Malformed HKLM `AgentKeyExchangeUrl` | `Machine policy load failed: AgentKeyExchangeUrl must be https://<host>[...]` (or the other `validate_agent_key_exchange_url` reasons) | `validate_agent_key_exchange_url`, `machine_policy.rs` |
| User key cannot be loaded from its `env://` source (variable unset, empty, refused name): scheme only, the keystore text and the variable name are dropped; popeye is never contacted | `Startup self-attestation failed for layer AgentKeyInjection: agent profile: agent.user_key could not be loaded from its env:// source` | `load_user_key`, `agent_session.rs`; tests `agent_refusal_user_key_message_is_scheme_only`, `agent_refusal_missing_user_key_never_contacts_popeye` |
| `user_key` URI outside the allowed schemes reaching the mint step | `Startup self-attestation failed for layer AgentKeyInjection: agent profile: agent.user_key does not use an allowed credential scheme (the value is not shown)` | `load_user_key`, `agent_session.rs` |
| Popeye transport failure, timeout, non-2xx, redirect, malformed body, non-agent principal, different `agent_id`, different `purpose`, invalid `on_behalf_of` | `Startup self-attestation failed for layer AgentKeyInjection: agent key mint refused: <popeye transport error: ...| popeye request timed out | popeye returned HTTP <n> | popeye redirect refused | popeye response malformed | popeye returned a non-agent principal | popeye returned a different agent_id | popeye returned a different purpose | popeye on_behalf_of invalid>` | `mint_failed` (`agent_session.rs`), `agent_key.rs` (`AgentKeyError`) |
| Bad `key_id`, bad or out-of-range `expires_at` | `Startup self-attestation failed for layer AgentKeyInjection: popeye key_id is not a canonical lowercase UUID` / `popeye expires_at is not an RFC 3339 timestamp` / `... is before the unix epoch` / `... is not in the future` / `... is beyond the requested lifetime (+60 s)` | `validate_minted`, `agent_session.rs` |
| Unmeasured token arm selected for an agent session (B-CR-01) | `Startup self-attestation failed for layer AgentKeyInjection: agent sessions run only on a measured token arm (WriteRestricted); this launch selected <arm>` | `agent_arm_refusal`, `launch.rs` |
| Gate: projections cannot be written, granted, sealed, held or verified; session id mismatch; chain write failed | `LayerAttestationFailed` for the agent session files, or for `EnforcementReceiptEmitter` when the chain write failed; child terminated | `write_agent_projections`, `launch.rs`; `agent_record_write_failure_refuses_and_reconciles`, `agent_record_session_id_mismatch_refuses`, `agent_receipt_fail_chain_write_refuses_agent` |
| Allow-all entry (`*`) in the network allowlist, CLI (plan 126.1-26) | `agent profile: agent sessions refuse an allow-all allowlist entry ('*'); list the hosts the agent may reach; refusing to inject a key` | `validate_inject_allowlist`, `profile/agent.rs`; classifier `allow_entry_is_allow_all`, `net_filter.rs`; test `agent_allow_all_mirrors_agree` |
| Allow-all entry, empty list or malformed entry, proxy side | `Sandbox initialization failed: Failed to start proxy: Configuration error: agent sessions refuse an allow-all allowlist entry ('*'); list the hosts the agent may reach` (malformed entry: `...Configuration error: agent session allowlist entry is invalid: <error>`) | `validate_session_allowlist`, `session_route.rs`; test `session_reach_start_refuses_allow_all_before_binding` |
| Credential reference naming the user key's environment variable: a profile value or key (extends bases included), `--env-credential`, a reference in `--env-credential-map`, or `--audit-sign-key`; compared case-insensitively (plan 126.1-27) | `agent profile: <path> names the same source as agent.user_key; the user key may only be read by the agent-key exchange (the value is not shown)` where `<path>` is e.g. `env_credentials.<key>`, `network.custom_credentials.<tool>.credential_key`, `--env-credential`, `--env-credential-map`, `--audit-sign-key` (never the reference text). With no profile available, or a profile that cannot be serialised: `agent profile: the agent profile is not available to check credential references (fail-secure: not started)` / `agent profile: the resolved profile cannot be checked for user key reuse (fail-secure: not started)` | `refuse_user_key_reuse`, `profile/agent.rs`; tests `agent_user_key_reuse_*` |
| The user key's VALUE (any variable name), or an appended variable named like its source, in the child environment (plan 126.1-28) | `Sandbox initialization failed: agent session: a child environment variable carries the user key or names its source; refusing to start (the value is not shown)` | `check_agent_env_pair` `launch.rs`, `check_agent_env_final`; tests `agent_user_key_value_*` |
| A static route credential equals the user key (plan 126.1-28) | `Sandbox initialization failed: Failed to start proxy: Configuration error: a route credential carries the agent session's user key; refusing to start the session proxy (the value is not shown)` | `refuse_user_key_credentials`, `session_route.rs`; test `session_user_key_value_route_credential_refused` |
| `agent` inside any `platform_overrides.<os>` slot, in the named file or any base, at parse time (plan 126.1-24) | `agent is not allowed inside platform_overrides (the agent block is top-level only)` (a base: `base profile '<name>' carries an agent block inside platform_overrides.<os>; the agent block may only be declared at the top level of the extending profile (the agent key contract is not inheritable)`) | `PlatformOverride::deserialize` `profile/mod.rs`; `reject_agent_in_base`; `apply_platform_overrides` |
| Final resolved profile's agent block differs from the top-level block of the one file named (plan 126.1-24) | `profile '<name>': the agent block of the resolved profile differs from the block declared in the named file; agent blocks are not inheritable and not overridable (fail-secure: not started)` | `check_agent_provenance`, `profile/mod.rs`; test `agent_provenance_final_invariant` |
| Explicit-file agent profile given as a relative path (plan 126.1-25) | `profile '<value>': a profile with an agent block must be given as an absolute path (a relative path resolves against the working directory, which an agent session can write); pass the full path, or place the profile in the user profile directory and use its name (fail-secure: not started)` | `locate_agent_profile_file`, `profile/mod.rs`; test `agent_origin_relative_explicit_refused` |
| Agent profile that is a link (symlink, junction, reparse point), whose directory is a link, or that resolves into the package store | `profile '<name>': a profile with an agent block must be a regular file, not a link (symlink, junction or reparse point); point --profile at the real file` / `...the directory holding a profile with an agent block must not be a link (symlink, junction or reparse point); use the real directory path` / `...a profile with an agent block must not resolve into the package store (pack content cannot choose where the user key is sent); copy it to the user profile directory instead` (each ending `(fail-secure: not started)`) | `locate_agent_profile_file`, `profile/mod.rs`; test `agent_origin_link_refused`, `agent_origin_pack_store_path_refused` |
| Explicit-file agent profile not directly inside the locked-down profile directory, or that directory or file fails the owner and DACL test (Windows, plan 126.1-25; remedy block since plan 126.1-47, R4-B-WR-02) | A multi-line `ProfileParse` text. Line 1, the reason: ``profile '<name>': a profile with an agent block is trusted only from a locked-down directory (<reason>) (fail-secure: not started)``, where `<reason>` is `it must be a file directly inside <dir>, found <path>`, or names the file or the directory and the owner or the trustee holding write-class rights. Line 2, a note: `The profile directory must be owned by Administrators and locked down so that only SYSTEM and Administrators can write to it.` Line 3, the header `Run from an ELEVATED PowerShell, one line at a time:`. Then exactly four command lines (three before plan 126.1-79): `New-Item -ItemType Directory -Force -Path '<dir>' \| Out-Null`, `takeown /F '<dir>' /A`, `icacls '<dir>' /reset`, `icacls '<dir>' /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX"`. The `/reset` (plan 126.1-79, R6-B-WR-04 class coverage) clears an explicit foreign ACE on the directory, which `/inheritance:r /grant:r` alone keeps. It does not run `/T`, so it does not clear an explicit ACE on the directory's OTHER children, and when the refusal is for the profile FILE itself the printed remedy is still the directory's, which is not proven to clear an explicit ACE on the file (deferred). The profile-folder `/reset` is proven by the sixth UAT run (2026-10-27) (block R7-P; `agent_acl_live_profile_dir` printed `acl_profile_dir outcome=refused` before it and `acl_profile_dir outcome=accepted` after it, on `C:\ProgramData\nono-r7-uat\profiles`; plan 87 had run the refused half against `%TEMP%` and the accepted half read-only on `C:\ProgramData\nono\profiles`). Since plan 126.1-58 every printed block ends on the prose terminator line `End of the elevated commands; nothing on or after this line is a command. Re-run nono once every line above has completed.` (`REMEDY_TERMINATOR`, rendered by the one `render_command_block`), so nothing a caller appends can land on a command line. | `read_trusted_profile`, `profile/agent_acl.rs`; `refuse`; `setup_hint`; `render_refusal`; tests `agent_acl_*`, `agent_acl_remedy_block_lines`, `agent_acl_remedy_parses_in_powershell` |
| Ancestor of the profile directory fails the owner or DACL test (plan 126.1-43, R3-B-WR-05; block form, same-form sink comparison and hardened sink step since plan 126.1-47, R4-B-WR-01, R4-B-WR-02, R4-B-CR-01 fix 1) | A multi-line `ProfileParse` text. Line 1: ``profile '<name>': a profile with an agent block is trusted only from a locked-down directory (ancestor <path>: <reason>) (fail-secure: not started)``. Note: `The directory <anc> (an ancestor of the profile directory) must be owned by Administrators and not writable by other users.` When the receipt sink lies under that ancestor, a second note (corrected by plan 126.1-88 to the current code text; the earlier "the last 6 commands below" note predates plan 126.1-58): for the sink's parent `The receipt sink <sink> lies directly under it and must be hardened too: the commands below harden the sink and this directory (its parent) together, freezing existing records before any ACL change.`, for a higher ancestor `The receipt sink <sink> lies under it and must be hardened too: the commands below check for links, create the sink and freeze its existing records BEFORE this directory's ACL changes, then harden the sink's parent and the sink.` Then the header `Run from an ELEVATED PowerShell, one line at a time:` and one command per line (`ancestor_commands`, four lines since plan 126.1-79): `takeown /F '<anc>' /A`, `icacls '<anc>' /reset`, `icacls '<anc>' /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX"`, `icacls '<anc>' /grant "*S-1-5-32-545:(CI)(WD,AD)"`. **Since plan 126.1-58 (R5-C-IN-01) no command is printed twice and the freeze comes first:** when the failing ancestor IS the sink's parent, the block is exactly the 13-line receipt-sink setup block of section 6.4 for that sink (its parent lines are the four ancestor commands); when it is a HIGHER ancestor, the block is the sink block's link checks, create, freeze and link listing (5 lines), then the four ancestor commands, then the sink parent's four lines and the four sink lines (17 lines). Before plan 126.1-79 these were 12 and 15 lines; `agent_acl_remedy_block_lines` now ASSERTS each form's count (profile object 4, ancestor with sink 13, higher ancestor with sink 17, ancestor without sink 4, system directory 1, agent sink refusal 13) and that every `takeown` has a `/reset`. The sink block's notes follow the reason line in both cases. The former 9-line form (ancestor re-ACL BEFORE the sink freeze) is withdrawn: it changed legacy records' effective access before freezing them. Every block ends on the terminator line above. The sink containment is decided over same-form paths (`same_form`, `profile/agent_acl.rs`: canonical when the path exists, otherwise the nearest existing ancestor canonicalized with the rest re-joined; a `..` component or nothing canonicalizable leaves the path unchanged so the sink step is omitted, never widened) compared by component (`sink_is_under`), so the verbatim `\\?\` ancestor and the plain sink path now match. For a volume root or a direct child of it (`C:\`, `C:\ProgramData`, `C:\Windows`) the note is `The system directory <anc> fails the ancestor rule. Restore its stock owner and ACL (do not re-own system directories with takeown), then re-run. Its current ACL:` and the only command is the read `icacls '<anc>'`. Every printed path is single-quoted with the `\\?\` prefix removed (`receipt_sink::command_path_text`, `receipt_sink.rs`, the one quoting rule); a path holding a quote (ASCII or Unicode), a bracket or a control character prints the note `No commands can be printed for this path: <error>` and no commands. The former sink step, a Users-wide inheritable modify + WRITE_DAC + WRITE_OWNER grant, is withdrawn (R4-B-CR-01). A failing profile object (file or directory) keeps the previous row's remedy | `refuse`, `refuse_with_sink`, `ancestor_setup_hint`, `profile/agent_acl.rs`; tests `agent_acl_ancestor_hint_names_ancestor`, `agent_acl_ancestor_hint_keeps_sink_rights` (checks against `receipt_sink::HARDENED_SINK_USERS_RIGHTS` / `HARDENED_SINK_WRITER_REQUIRED_RIGHTS`, not a test-local copy, R4-B-IN-02), `agent_acl_ancestor_hint_passes_ancestor_rule`, `agent_acl_ancestor_hint_system_directory_not_reowned`, `agent_acl_sink_step_verbatim_ancestor`, `agent_acl_remedy_block_lines`, `agent_acl_remedy_parses_in_powershell` (PowerShell 5.1's own parser over every block kind, and an AST command-name allow-list), `agent_acl_no_broad_sink_grant`; live (ignored) `agent_acl_live_user_owned_ancestor_named`, `agent_acl_live_scratch_root` |
| Agent block together with `extends`, `session_hooks.before` or `.after`, a non-empty `hooks`, `packs`, or a dynamic token (`@provider:query`) in any of 19 path lists, at the top level or in ANY `platform_overrides.<os>` block (plan 126.1-35, R3-B-CR-02, R3-B-WR-04) | `Profile parse error: profile '<path or bytes>': an agent profile must be self-contained: <field path> is not allowed in a profile with an agent block (no extends, hooks, packs or dynamic tokens; fail-secure: not started)`. `<field path>` is e.g. `extends`, `session_hooks.before`, `hooks`, `packs`, `platform_overrides.windows.session_hooks.before`; for a dynamic token it is followed by ` (dynamic token)`, e.g. `filesystem.read (dynamic token)`. The message names the field path, never a value | `self_contained_refusal`, `check_self_contained`, `validate_agent_profile_self_contained`, `profile/mod.rs`; tests `agent_self_contained_*` (11) |
| Agent block together with a template token outside the built-ins (a bare `$NAME`, `${...}` or `%NAME%`) in any string value or object key, at the top level, in the agent block or in any `platform_overrides.<os>` block (plan 126.1-36, R3-B-CR-01) | `Profile parse error: profile '<path or bytes>': an agent profile must be self-contained: <field path>: a non-built-in environment template is not allowed (only $WORKDIR, $HOME, $TMPDIR, $UID, $XDG_*, $NONO_CONFIG, $NONO_PACKAGES and a leading ~; fail-secure: not started)`. `<field path>` is e.g. `filesystem.read[0]`, `environment.set_vars.<key>`, `platform_overrides.windows.filesystem.read[0]`; a matching object KEY is reported as `<parent>.<key>` literally, the key text is never echoed; the variable's name and value are never shown | `check_agent_templates`, `profile/mod.rs`; classifier `non_builtin_template_tokens`, `policy.rs`; `BUILTIN_TEMPLATE_VARS`, `profile/mod.rs`; tests `agent_template_*`, `template_tokens_*`, `agent_cli_template_*` (built binary) |
| The same condition reaching path expansion of an agent profile (second line of defence; plan 126.1-36) | `Profile parse error: profile path template rejected: a non-built-in environment template in an agent profile (fail-secure: not started)` | `expand_profile_path`, `capability_ext.rs`; tests `expand_profile_path_agent_refuses_without_lookup`, `from_profile_agent_env_template_refused_even_without_parse_rule` |
| Any profile (not only agent): an error building a capability for a path whose template reads the environment (plan 126.1-36) | `Configuration parse error: Profile path template '<template>' was rejected (the expanded path is not shown because the template reads the environment)`. The skip warning for the same kind of path now ends with the template instead of the expanded path | `shield_env_template`, `profile_path_display`, `capability_ext.rs`; tests `profile_path_display_template_when_env_sourced`, `shield_env_template_hides_the_expanded_path_only_for_env_templates` |
| Agent profile under the session's working directory or under a Write/ReadWrite grant (plan 126.1-25) | `agent profile: profile '<path>' declares an agent block but lies under the working directory '<dir>', which a child can write; use an absolute path outside the session's writable directories, or place the profile in the user profile directory (fail-secure: not started)` / `...but lies under '<grant>', which this session grants write access to; a child could rewrite it before the next run; ...` | `validate_agent_profile_location`, `profile/agent.rs`; tests `agent_origin_writable_grant_refused`, `agent_origin_workdir_refused` |
| Agent session on a receipt sink that is not hardened: Legacy for any reason (descriptor, foreign capped owner, label, untrusted ancestor), a reparse point anywhere in the chain, an unreadable descriptor, not a directory, or cannot be inspected (plans 126.1-46, -55, -56, -57; R4-B-CR-01, R5-B-CR-01); refused at step 2, before the mint, with no descriptor write, on the race path too | A multi-line `NonoError::Setup` text. Line 1: `receipt sink <dir> <reason>; an agent session requires the hardened sink shape (fail-secure: not started)`, where `<reason>` is `is in the legacy (pre-hardening) shape: <LegacyReason text>` (the four texts are in section 1), `cannot be held and classified (<error>)` (a reparse point, an ancestor that resolves elsewhere, a non-directory or an unreadable descriptor, one line), or `cannot be inspected (<error>)`. Notes: `The commands below bring the sink to the hardened shape; no existing record is moved, rewritten or deleted.`, then the four notes of the sink setup block (section 6.4). Then the header `Run from an ELEVATED PowerShell, one line at a time:`, the 13-line receipt-sink setup block of section 6.4 for `<dir>` (9 lines for a sink whose parent is a system directory; 12 and 8 before plan 126.1-79 added the parent `/reset`), one command per line, and the terminator line. A path that cannot be quoted prints `No setup commands can be printed for this path: <error>` and no commands | `ensure_hardened_sink`, `hardened_sink_refusal` (`agent_session_files.rs`); tests `agent_sink_hardened_required`, `agent_refusal_names_reason`, `agent_missing_sink_race_no_descriptor_write`, `agent_acl_remedy_parses_in_powershell` (parses this block too), `agent_cli_dry_run_exits_zero_and_never_loads_the_user_key` (the real binary on a legacy host) |
| Guarding or writing the receipt sink fails, on the path of a non-agent session, the daemon or the broker (plan 126.1-45, R4-B-WR-03; four causes since plan 126.1-58, R5-B-IN-03, R5-C-IN-12, plan-checker warning 8) | The error names ONE of four causes in its first sentence (`SinkHintCause::first_sentence`): **CreateFailed** `the receipt sink <sink> could not be created in the hardened shape.` (a failed parent or sink create); **DescriptorUnreadable** `the receipt sink <sink> could not be read: it could not be held, or its security descriptor or label could not be read, so it cannot be classified.` (every verdict READ failure, raised as `Snapshot("receipt_sink: cannot hold and classify the sink (<detail>): ...")`, so the word "apply" never describes a read); **LegacyGuardFailed** `the receipt sink <sink> is not in the hardened shape, and this account cannot guard it.` (the DENY ACE or label write failed; same `LabelApplyFailed`/`DaclApplyFailed` variant, path and code as the core error); **BroadGrant** `any local user can re-ACL or delete records on this sink; nono does not write there. The receipt sink <sink> grants Everyone, Authenticated Users, Users or Interactive a right to re-ACL, re-own, rename or delete it (a broad grant); refusing to write receipts into it.` Since plan 126.1-73 (R6-B-IN-02) BroadGrant has a second first-sentence form for a broad ANCESTOR, the same lead followed by `An ancestor of the receipt sink <sink>, <ancestor>, grants Everyone, Authenticated Users, Users or Interactive a right to re-ACL, re-own, rename or delete it (a broad grant); refusing to write receipts into the sink.` (`BROAD_GRANT_ANCESTOR_REFUSAL`), and, when the ancestor is above the sink's parent (decided by component), the next line `<ancestor> is above the sink's parent; the commands below do not change it: restore its stock ACL first.` (`BROAD_GRANT_ABOVE_PARENT_NOTE`). Then: ` See proj/AGENT-KEY-SESSION-CONTRACT.md section 6.4 'Receipt sink'. An administrator can bring it to the hardened shape, without moving, rewriting or deleting any existing record, by running the commands below in an elevated PowerShell.`, the four notes of the sink block, the header, the 13-line block (since plan 126.1-79; 12 before) one command per line, and the terminator line `End of the elevated commands; nothing on or after this line is a command. Re-run nono once every line above has completed.` The error's own ` (HRESULT: 0x<code>)` suffix, for the label and DACL variants, now lands on that PROSE line, never on a command. It never suggests a per-user `(OI)(CI)F` grant and never mentions the user profile or the working directory. **Withdrawn (plan 126.1-58):** the plan-53 "paste caveat" (copy the last command line without the suffix); the block can be pasted exactly as printed. The broker prints the same text for the same cause (section 1, broker mirror) | `SinkHintCause`, `sink_hint_text`, `sink_error_hint`, `broad_grant_error`, `REMEDY_TERMINATOR` (`receipt_sink.rs`); fixture `sink_hint_texts.txt`; tests `sink_hint_cause_specific`, `sink_hint_ends_with_prose`, `sink_hint_is_sink_specific`, `sink_hint_texts_match_file`, `sink_hint_parses_in_powershell` (2 sinks x 5 errors x 3 forms, bare, RequireReceipts-wrapped and as rendered, through PowerShell 5.1's own parser: `checked=30` at plan 71; since plans 73 and 75 2 sinks x 9 errors x 3 forms, `checked=54`, the two BroadGrant ancestor forms and the two LegacyUnguarded forms included) |
| A receipt sink, or any ancestor of it, is a junction, symbolic link or other reparse point, or an ancestor resolves elsewhere (8.3 or redirected spelling), on any session (plans 126.1-54, -56, -57; R5-B-CR-01 fix 1) | The verdict read fails: for an agent session the refusal above with `cannot be held and classified (<path> is a reparse point (junction or symbolic link); refusing to follow it)` (or `an ancestor resolves elsewhere: <walked> opens as <final>`, or `the sink <dir> resolves elsewhere: it opens as <final>`); for a non-agent session the DescriptorUnreadable hint above, with no write into the sink | `nono::open_directory_holding`, `nono::walk_ancestors_no_follow`, `check_sink_final_path`, `held_sink_verdict`; tests `sink_verdict_junction_is_err`, `sink_verdict_ancestor_junction_is_err`, `guard_refuses_junction_without_writing` |
| A Legacy receipt sink with a broad grant (Everyone, Authenticated Users, Users or Interactive holding any `REACL_OR_DELETE_CLASS` right; the withdrawn `cr01_grant` shape), any session (plan 126.1-57, R5-B-WR-04; operator default "broad-grant refusal ON") | The BroadGrant cause above, as `Snapshot("receipt_sink: <hint>")`, before any write, from the guard and again from the writer. A non-agent session then follows its D-04 posture (visible degrade, or abort under `RequireReceipts`); an agent session never gets here (it refuses every Legacy sink). Since plan 126.1-73 (R6-B-IN-02) the same refusal applies when any WALKED ANCESTOR carries the broad grant, with the ancestor form of the BroadGrant cause | `refuse_broad_grant`, `broad_principal_can_reacl_or_delete`, `HeldVerdict.broad_ancestor`, broker `broker_refuse_broad_grant`; tests `broad_grant_rows` (16 rows), `broad_grant_sink_refused`, `broad_grant_ancestor_refused`, `broad_grant_ancestor_refused_under_seam`, `broker_broad_grant_ancestor_refused` |
| A launch on a Low-IL arm (`BrokerLaunch` PTY, `LowIlPrimary`) beside a receipt sink that is not Hardened, any session (plan 126.1-76, operator decision W6) | `Startup self-attestation failed for layer EnforcementReceiptEmitter: this launch runs a Low-IL child with the user's SIDs (<Arm>); it requires a Hardened receipt sink, and the sink <path> is in the legacy shape (<LegacyReason text>) (fail-secure: not started).` (or `is not classifiable (<error>)`), then `SINK_HINT_POINTER`, the sink block's notes, the header, the 13-line setup block and the terminator; an unresolvable sink: `... and the receipt sink could not be resolved (<error>) (fail-secure: not started).` with no block. Gate stage, before resume and before any receipt; fail-closed whatever `RequireReceipts` says; no corrective `Refused` record for a non-agent session. The broker, on the PTY arm, writes ONE `Refused` broker record (never `Ran`), terminates the child and fails with `the PTY arm's Low-IL child requires a Hardened receipt sink; the broker's sink is not Hardened or could not be classified` | `low_il_arm_requires_hardened_sink`, `low_il_arm_sink_remedy` (`launch.rs`); broker `broker_record_and_resume`, `PTY_SINK_NOT_HARDENED`; tests `low_il_arm_seam`, `low_il_arm_refusal_ignores_require_receipts`, `broker_pty_refuses_before_ran`, `broker_pty_sink_hardened_false_on_errors` |
| A chain file cannot be read or created (plan 126.1-77, R6-B-IN-03) | `Snapshot`: `receipt_sink: cannot read the descriptor of chain file <path> (<detail>).`, `receipt_sink: cannot read the contents of chain file <path> (<detail>).` or `receipt_sink: cannot create chain file <path> (<detail>).` (the detail is e.g. `a security descriptor read failed with OS error 0x00000005`), then `SINK_HINT_POINTER`, the sink's setup block and `REMEDY_TERMINATOR`. Never the word "apply". A chain file that is a reparse point or a directory is refused with the core texts `<path>: is a reparse point (link); refusing to follow it` / `<path>: is a directory, not a regular file`; a resume whose last record names another session: `receipt_sink: refusing to resume <path>: its last record does not name this session`. The broker mirrors all three prefixes | `chain_file_read_error`, `chain_file_create_error`, `CHAIN_FILE_DESCRIPTOR_READ_PREFIX`, `CHAIN_FILE_CONTENTS_READ_PREFIX`, `CHAIN_FILE_CREATE_PREFIX`, `resume_point`; tests `chain_file_read_error_says_read`, `chain_file_create_error_says_create`, broker twins |
| The live chain file cannot be held, or the held file fails the identity check (plan 126.1-67, R5-C-IN-03, R5-C-IN-05; stage `ChainHold`) | Causes: `receipt_sink: cannot hold the live chain file <path>: <e>`, `receipt_sink: refusing to hold the live chain file <path>: its owner/DACL is not the protected chain-file shape (<reason>)`, `receipt_sink: cannot read the held live chain file <path>`, `receipt_sink: refusing to hold the live chain file <path>: its last record does not name this session`. **Agent session:** a post-spawn refusal at stage `ChainHold` (terminate reason `receipt chain hold failed`; one corrective `Refused` record, child terminated). **Non-agent session:** one `nono_security::telemetry_degraded` line `the live chain file could not be held; another process may delete or replace it on a legacy sink` (no cause, no path) and the launch continues. **Non-agent session under `RequireReceipts`:** `Startup self-attestation failed for layer EnforcementReceiptEmitter: receipt chain hold failed under require_receipts policy: <cause>`, child terminated. Since plan 126.1-77 the hold opens no-follow, so a link at the chain-file name is a hold failure with the cause `...: is a reparse point (link); refusing to follow it`. Since plan 126.1-76 a non-agent session whose gate wrote no chain record (`chain_written` false) gets NO hold attempt and no line | `hold_session_chain_file`, `chain_hold_outcome`, `record_chain_hold_failure`, `CHAIN_HOLD_DEGRADED_WARNING`, `PostSpawnStage::ChainHold` (`launch.rs`); tests `chain_hold_outcome_seam`, `chain_hold_refuses_foreign_shape`, `chain_hold_refuses_wrong_session_tail`, `chain_hold_missing_chain_file_is_err` |
| `RequireReceipts=1` and the enforcement receipt could not be written (plan 126.1-58, R5-C-IN-12) | After the error line (which names the sink and the cause, and for a sink error carries the hint and its terminator), the operator render prints its own line for this layer: `nono:   EnforcementReceiptEmitter: machine policy requires receipts (RequireReceipts=1) and this launch could not write its enforcement receipt to the receipt sink, so it was not started. The message above names the receipt sink and the cause; where it prints elevated commands, an administrator runs them as printed, then re-run nono.` It no longer prints the `ClearStaleLayerResidue` line (`could not be confirmed at startup ... -vv --log-file`); the core `NonoError::remediation()` is unchanged (WR-14 still undecided, section 8) | `render_error_for_operator`, arm `"EnforcementReceiptEmitter"` (`main.rs`); test `render_error_for_operator_receipt_emitter_arm` |
| A write or read-write capability handle requested for a path inside the receipt sink (any session) | `Sandbox initialization failed: Windows supervisor refused a write handle inside the receipt sink` | `open_windows_supervisor_path`, `crates/nono-cli/src/exec_strategy_windows/supervisor.rs` |

**Warnings that are not refusals (round 6).**

| Condition | Text | Source |
|---|---|---|
| A process meets a Legacy receipt sink (non-agent session, daemon, broker; plan 126.1-57, R5-B-WR-04) | One `nono_security` warning, `receipt_sink: the receipt sink is in the legacy (pre-hardening) shape; applying the phase-118 guard. An administrator can bring it to the hardened shape with the setup commands`, with the fields `sink` (the held long-form path) and `reason` (the `LegacyReason` text), no record contents. **Once per sink path per process:** a short-lived `nono run` warns at most once per run; the long-lived `nono-agentd` warns once per sink path for its WHOLE lifetime, so a daemon that started before a sink became Legacy gives one line when it first meets it, and a later daemon restart gives another (plan-checker warning 5); each broker process serves one launch, so the broker warns once per launch that meets a Legacy sink. **Stale on an unguarded sink (plan 126.1-75 deviation 3, deferred):** the text still says "applying the phase-118 guard", which is false where the guard makes no write (the LegacyUnguarded row below); the LegacyUnguarded warning beside it says what happens. The text lives in code (`LEGACY_SINK_WARNING` and the broker's `MIRROR_LEGACY_SINK_WARNING`), so it is recorded in `deferred-items.md`, not changed here | `warn_legacy_sink_once`, `LEGACY_SINK_WARNING` (`receipt_sink.rs`), broker `broker_warn_legacy_sink_once`; tests `legacy_sink_warns_once_per_path`, `broker_legacy_warns_once_per_path` (seen to fail once in 9 full broker runs, plan 73; a tracing callsite-interest race; deferred) |
| A non-agent session, the daemon or the broker writes a receipt to a `Legacy(ForeignOwner)` or `Legacy(UntrustedAncestor)` sink whose labels pass the label rule, with NO guard write (plan 126.1-75, R6-B-WR-01, the measured W13 decision) | Beside the `nono_security` line above, once per sink path per process, one plain warning `receipt_sink: the receipt sink is not in the hardened shape and the phase-118 guard adds nothing there; writing the receipt unguarded` (`LEGACY_UNGUARDED_WARNING`) with the field `remedy` LAST, so the logged line ends on the terminator. The remedy (`SinkHintCause::LegacyUnguarded`, the fifth hint cause) reads, verbatim from `sink_hint_texts.txt`: `the receipt sink <sink> is not in the hardened shape (<LegacyReason text>); receipts are still written to it, but whoever owns the sink or controls an ancestor of it can rename or delete them, and the sink was judged to deny every confined child only when nono read it: its owner can add an access entry afterwards, and no per-session deny entry is written to override it.` (the clause after "rename or delete them" since plan 126.1-90, R7-B-IN-01: the time-of-check premise, section 1), then the pointer, the notes, the header, the setup block and the terminator. The receipt IS written | `legacy_guard_action`, `warn_legacy_unguarded_once`, `LEGACY_UNGUARDED_CONSEQUENCE`, `LEGACY_UNGUARDED_WARNING`, broker `broker_legacy_guard_action`, `MIRROR_LEGACY_UNGUARDED_*`; tests `guard_rows_cli`, `unguarded_sink_no_descriptor_write`, `unguarded_revoke_writes_nothing`, `unguarded_hint_once_per_path`, `fresh_host_sink_unseamed`, broker `broker_guard_rows`, `broker_unguarded_sink_no_descriptor_write` |
| The broker cannot hold its live segment (plan 126.1-61) | `broker: could not hold the live receipt segment — degrading visibly (D-04); the child may be able to delete or rename it`, with the error as a field; the launch continues | `broker_hold_segment_or_warn`; test `broker_segment_hold_refuses_substitute` |
| The session job does not empty within the drain bound (plan 126.1-67 fixed text) | `nono_security`: `the session job did not empty within the drain bound; held session files stay held until supervisor exit` | `JOB_DRAIN_TIMEOUT_WARNING` (`launch.rs`) |
| A stale projection at reconcile / at finish (plan 126.1-66) | the two fixed texts quoted in section 4 | `STALE_PROJECTION_WARNING`, `STALE_AT_FINISH_WARNING` |

**`nono receipt verify` verdicts (Windows, plan 126.1-62; exit codes since plan 126.1-90).** Per segment,
one fixed text; any FAILED or MISSING line makes the command exit 1 and print `Result: FAILED — a segment
failed its chain or provenance check.` (JSON: `verified: false`, `provenance: failed`, the reason under
`error`), or, on a sink that could not be held and classified, `Result: FAILED — the sink could not be
held and classified (<detail>); no segment was read.` A session whose segments all verify exits 0 on a
Hardened sink and 2 (`ActionRequired`) on a Legacy one (section 4; `nono receipt verify --help`, EXIT
CODES).

| Verdict | When |
|---|---|
| `verified` | protected segment, chain intact, consistent with the session |
| `LEGACY (unprotected segment: chain checked, provenance limited to the owner)` | a pre-plan-45 segment (passes; provenance is only its owner) |
| `FAILED (foreign: <reason>)` | a reparse point, an unparseable or unexpected descriptor, or a protected-style file that is not the exact chain-file shape; its records are not read. A frozen pre-plan-45 record (plan 126.1-78) is LEGACY, not foreign |
| `FAILED (foreign: the segment is a reparse point)` / `FAILED (foreign: the segment is a directory, not a regular file)` (plan 126.1-90) | the no-follow probe of the segment NAME found a junction, a symbolic link or a directory (`SEGMENT_REPARSE_REASON`, `SEGMENT_DIRECTORY_REASON`); it is never followed or read |
| `FAILED (not read: the sink could not be held and classified)` (plan 126.1-90) | the sink could not be held and classified; one primary line, detail `no segment was opened: a path whose sink verdict could not be read is never read through` (`SINK_UNCLASSIFIED_SEGMENT_VERDICT`); exit 1 |
| `FAILED (foreign: the segment carries a mandatory label below Medium (written by a low-integrity process))` (plan 126.1-78) | any label ACE of the segment is below Medium; checked through the same no-follow handle before the owner/DACL; its records are not read |
| `FAILED (foreign record: a record names another session)` (plan 126.1-78) | after the chain verifies, a record's `receipt.session_id` is not the segment's session (includes the broker's `unknown-session` fallback segments); detail `<n> of <m> record(s) break this rule; the chain itself is intact, and no record content is printed` |
| `FAILED (foreign record: a record's entry path does not match the segment kind)` (plan 126.1-78) | a record in `<sid>.broker.jsonl` that is not `EntryPath::Broker`, or a `Broker` record in `<sid>.jsonl`; same detail |
| `FAILED (foreign writer)` | the broker segment's writer (or the single ACE of a foreign broker file) is not the primary's writer; the detail names both SIDs |
| `FAILED (mixed provenance)` | protected and legacy segments in one session, or legacy segments with different owners |
| `FAILED (not produced by this session's launch)` | a broker segment when the last primary record is not a `Ran` broker arm |
| `MISSING (expected for token arm <arm>)` | no broker segment although the last primary record is `Ran` with `BrokerLaunch` or `BrokerLaunchNoPty` |
| `FAILED (missing primary segment)` | a broker segment with no primary |
| `FAILED` | the chain itself is broken, or the file cannot be read or parsed (parse errors name line, category and column only) |

**Proxy responses (HTTP, to the child).** These are wire responses, not process errors.

| Condition | Response | Source |
|---|---|---|
| Any malformed request header block (section 3 (e)), or a forward-HTTP `Host` that differs from the request-target authority | `HTTP/1.1 400 Bad Request`, `Content-Length: 0`, `Connection: close` | `refuse_malformed`, `server.rs` |
| Request line, header block or body not received within the deadline | `HTTP/1.1 408 Request Timeout`, `Content-Length: 0`, `Connection: close` | `REQUEST_TIMEOUT_RESPONSE`, `server.rs`; `REQUEST_READ_TIMEOUT`, `reverse.rs` |
| Request line over 8 KiB without a line feed (plan 126.1-31) | `HTTP/1.1 414 URI Too Long`, `Content-Length: 0`, `Connection: close`; audited `MalformedRequest`; bounded drain | `MAX_REQUEST_LINE` and `reject_and_drain`, `server.rs` |
| Header block over 64 KiB, or one header line with no line feed within the budget (plan 126.1-31) | `HTTP/1.1 431 Request Header Fields Too Large`, `Content-Length: 0`, `Connection: close`; audited `MalformedRequest`; bounded drain | `MAX_HEADER_SIZE` and `reject_and_drain`, `server.rs` |
| Request line that is not strict `METHOD SP target SP HTTP/1.0` or `HTTP/1.1`, or non-UTF-8 head bytes, on CONNECT, forward or reverse (plan 126.1-31) | `HTTP/1.1 400 Bad Request`, `Content-Length: 0`, `Connection: close`; audited `MalformedRequest` | `parse_request_line_strict`, `http_headers.rs`; `refuse_malformed`, `server.rs` |
| Body over the size limit | `413` | `body_or_refuse`, `reverse.rs` |
| Wrong or missing session token, or an expired key | `401` | `reverse.rs`, `deny_session_expired` |
| CONNECT or forward HTTP to an injected host, or to a malformed host in an agent session | `403` | `session_gate_denial`, `server.rs` |
| The upstream request write fails (I/O error) or times out, on any handler: reverse, session route, either SPIFFE handler, or forward HTTP (plan 126.1-51, R4-A-WR-01, R4-A-IN-04) | `502`, plus exactly one `UpstreamConnectFailed` audit denial with the fixed reason `upstream request write failed` or `upstream request write timed out` (forward path: `HTTP/1.1 502 Bad Gateway`, `Content-Length: 0`, `Connection: close`). The upstream's early response, if any, is not relayed | `write_upstream_or_deny` `reverse.rs`, `deny_forward_upstream` `server.rs` |

Tests: `agent_profile_*`, `agent_launch_refuses_*` (client and daemon),
`agent_launch_refusal_is_placed_before_launch_in_handle_launch`, `agent_refusal_*`, the nine
`agent_refusal_e2e_*` modes, `agent_msg_*`, and the built-binary tests in
`crates/nono-cli/tests/agent_session_cli.rs` (5; plan 126.1-25 added the explicit-file refusal test).

The remediation code attached to every `LayerAttestationFailed`, including a mint refusal, is
`ClearStaleLayerResidue` (`error.rs`, open item WR-14). For a mint refusal there is no stale
residue; the operative information is the reason string. WR-14 is unchanged by round 6: instead of
changing that core mapping, plan 126.1-58 gave the operator render a named arm for
`EnforcementReceiptEmitter` (the `RequireReceipts` row above), so a receipt-sink abort no longer prints
the misleading `--log-file` line.

---

## 6. Spec deviations and trust model

### 6.1 D-01: injection uses per-service reverse routes, not CONNECT-host matching

**To the spec owner.** NONO v0.4.2 section 3 says matching "is on the exact host the child connects to
through the proxy (CONNECT host, case-insensitive, no wildcard)". That is not what was built. The
fork's nono-proxy does not terminate TLS: a CONNECT is a blind tunnel and the upstream TLS-interception
code is not ported (`ProxyHandle::intercept_ca_path` returns `None`, `server.rs`). A proxy that
cannot see inside the tunnel cannot add a header to it. Injection therefore happens on plain-HTTP
reverse routes on loopback, one per `inject_on` service, at `/svc/<service_id>`
(module doc of `session_route.rs`). To keep the injecting route the only path to those services, CONNECT and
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
(`DIR_SUPERVISOR_EXTRA`, `agent_session_files.rs`), so `.end.json` can be written after the child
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
   `agent_session_files.rs`; `grant_child_read`). Clones of `SessionDir` share one
   grant and seal state (`Arc<Mutex<..>>`, plan 126.1-30), so the reconcile after the seal sees the
   sealed state and its rewritten projection still passes the structural check. Because `OW` is applied at creation and at
   the final seal, no later re-grant exists for it to break.
3. **The supervisor's record hold.** DELETE and FILE_DELETE_CHILD are **not** covered by the
   restricted-SID pass: the plan 126.1-19 live probe showed a `WriteRestricted` child deleting both
   record files when only the DACL protected them. The supervisor therefore opens both files with
   `FILE_SHARE_READ` only and keeps the handles until the JOB IS EMPTY (`hold_records`,
   `agent_session_files.rs`, share mode in `open_record_for_hold`; `RecordHold`; the lifetime rule is in section 1,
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
   (`agent_session_files.rs`, `check_record_dacls`), a trustee allowlist: the DACL must be
   protected, hold only allow and deny ACEs without inheritance flags, and name only SYSTEM,
   Administrators, the user, `OW` and the declared child SIDs, each within its maximum mask; `OW` is
   required on every file and on the sealed directory; the directory may hold only the three record
   names; an empty child-SID list is refused. Trustee aliases are resolved to SIDs before they are compared
   (plan 126.1-30, R2-B-IN-02; `resolve_trustee_sid`, `agent_session_files.rs`, `trustee_max_mask`): `SY`, `BA`, `OW` and literal SIDs as is, the built-in Administrator alias `LA` through
   `ConvertStringSidToSidW`, so a supervisor running as the built-in Administrator is accepted; `LG`
   (Guest) is refused by name and any alias that does not resolve is a refusal (tests
   `agent_files_trustee_alias_resolved`, `agent_files_trustee_alias_message`). The launch is refused if
   any check fails. (This replaces
   `verify_no_child_write`, which could not see the SIDs the child writes through, B-WR-01.)
5. **A foreign `.end.json`.** If `<sid>.end.json` already exists when the supervisor writes it, the
   file is moved aside as `.end.json.foreign` (then `.foreign.1`, ...) with `nono_security` logging, and
   the genuine record is written (`write_end_record`, `agent_session.rs`; on the console and panic paths
   the quarantine is silent, the `.foreign` file being the evidence).
6. **No write handle into the sink.** A Write or ReadWrite capability request inside
   `%ProgramData%\nono\receipts` is refused for every session, before and after the open
   (`open_windows_supervisor_path`, `supervisor.rs`). Residual: a hard link to a sink file from
   outside the sink resolves to its outside name. The earlier reason given here ("the sink chain files
   carry a DENY ACE for the session SID") holds only on a legacy sink: a hardened sink has no DENY ACE,
   and every chain file instead carries a protected DACL with no allow ACE for the session SID (plan
   126.1-45). Whether a `WriteRestricted` child can hard-link a chain file under that DACL was not
   probed live; creating one needs `FILE_WRITE_ATTRIBUTES` on the target, which that DACL grants to no
   non-trusted principal (plan 126.1-77, T-126.1-305 accepted). What the child can and cannot do to the chain files on each sink shape is measured in
   section 1 ("The receipt sink and the child").

**What the records guarantee.** Read-only to the child, not re-ACLable, not deletable or renamable
while the supervisor lives, and not plantable (creating a file needs FILE_ADD_FILE, which the
restricted pass denies). Evidence: the live probe `agent_files_acl_live` (section 7). Reconciliation
with spike A14: A14 measured that an `OW` ACE strips the owner's implicit WRITE_DAC, which is why the
first design rejected `OW`; plan 126.1-19 uses that effect on purpose, applying `OW` to the files at
creation and to the directory at the seal so that no supervisor re-grant is needed afterwards.

### 6.3 `agent.services.gateway` is required, and checked when it is injected (A6, B-IN-03)

The exchange endpoint is derived from the gateway FQDN, so every agent profile needs a
`services.gateway` entry, even when `gateway` is not in `inject_on` (`validate_agent_config`, `profile/agent.rs`). The
gateway is checked against the network allowlist **whenever it is in `inject_on`**, like every other
injected service (`validate_inject_allowlist`, `profile/agent.rs`; test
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
(`AGENT_USER_KEY_SCHEMES`, `profile/agent.rs`, pinned by `agent_user_key_schemes_pinned_to_measurement`; every listed scheme
must also have a body rule in `validate_user_key`, pinned by `agent_user_key_every_scheme_has_body_rule`,
plan 126.1-26). The reference and value refusals for the same variable are in section 2. The body must be
`NAME` matching `[A-Za-z_][A-Za-z0-9_]*` and must pass the keystore's dangerous-name check
(for example `LD_PRELOAD` is refused), and since plan 126.1-47 it may not be a name in
`TEMPLATE_ENV_NAMES` (section 2). `keyring://` is **excluded by measurement**:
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
`profile/mod.rs`, no wildcard arm). A pack store profile, a registry pack and the built-in policy
are refused (`check_agent_block`, `profile/mod.rs`), because the agent block chooses where the user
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
named (`check_agent_provenance`, `profile/mod.rs`, called from `load_profile_with_context`, with the raw top-level agent of the named file read before `extends` resolution). Every other
spelling is closed: an `agent` key inside `platform_overrides.<os>` is refused at parse time in every
slot and every file at any depth (`PlatformOverride::deserialize`); a base profile carrying an
agent block, directly or in its override slots, is refused (`reject_agent_in_base`);
`apply_platform_overrides` refuses a programmatically built override that carries one and puts
the profile's own block back after the merge, so an OS override without an agent block no longer deletes
the user's block. A secondary discovery guard fails when any new production site sets an agent field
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
block. The rule is `validate_agent_profile_self_contained` (`profile/mod.rs`), which calls
`check_self_contained`; that function destructures `Profile`, `FilesystemConfig` and
`PolicyPatchConfig` exhaustively (no `..`), so adding a field without classifying it fails to compile
(E0027). Since plan 126.1-47 (R4-B-IN-03) every struct-typed field it used to bind with `_` is bound by
name and destructured exhaustively too, with one class comment per field. **Withdrawn (R5-C-WR-02):** the
plan-53 sentence that "the destructure is self-contained at every level". It skipped exactly the two
structs that carry host processes, `SessionHooks` and `HooksConfig`, which were read by field, so a new
`SessionHooks` field (for example an `on_error` hook) compiled cleanly. **Since plan 126.1-68** the
destructure names these 20 structs, each as `let <Name> { .. all fields .. }` with no `..` rest
pattern: `Profile`, `ProfileMeta`, `SecurityConfig`, `NetworkConfig`, `CustomCredentialDef` (every value
of `network.custom_credentials`, all 17 fields, each class (d) with a reason), `DiagnosticsConfig`,
`DiagnosticsRedaction`, `LinuxConfig`, `SecretsConfig`, `EnvironmentConfig`, `WorkdirConfig`,
`RollbackConfig`, `OpenUrlConfig`, `CapabilitiesConfig`, `AipcConfig`, `CommandsConfig`, `SessionHooks`
(`before` and `after`, each class (a), refused when present), `HooksConfig` (`hooks`, class (a),
refused when non-empty), `FilesystemConfig` and `PolicyPatchConfig`. The LEAF structs `SessionHook` and
`HookConfig` have no destructure because they are refused WHOLESALE: a present `SessionHook` and any
`HookConfig` entry are refused, so no field of theirs can widen what an agent profile runs.
**Withdrawn (R6-C-WR-02):** the plan-71 sentence "Only scalars, name lists, enums, `agent` itself and the
resolver-set `agent_source` stay `_`"; six struct-typed `CustomCredentialDef` fields (`auth`,
`endpoint_rules`, `aws_auth`, `spiffe`, `capture`, `rate_limit`) were still bound `_`, so a new field in
`OAuth2Config` (a `token_command`) or in `SpiffeAuthConfig::Jwt` (a helper) compiled cleanly. **Since
plan 126.1-85 the destructure goes variant by variant to the leaves, under a stop rule** written once
in the comment above the `custom_credentials` loop of `check_self_contained`: a LEAF is a scalar, a
`String` or a collection (`Option`, `Vec`, `HashMap`) of those; every struct is destructured field by
field with no `..`, and every enum is matched variant by variant with no wildcard arm. **Since plan
126.1-97 (R7-C-IN-06) an enum is NEVER a leaf, not even a unit-only one.** `inject_mode` (`InjectMode`)
is matched as `Header` / `UrlPath` / `QueryParam` / `BasicAuth` and `kind` (`CaptureResponseFieldKind`)
as `Opaque` / `Jwt`, each arm with a one-line classification, so a new variant fails to compile (E0004)
until it is classified; neither enum is `#[non_exhaustive]`, so the cross-crate match is exhaustive
(perturbation P1 of plan 97: `error[E0004]: non-exhaustive patterns: &nono_proxy::config::InjectMode::Probe
{ .. } not covered`). **Withdrawn (R7-C-IN-06):** the plan-85 wording "or a unit-only enum" as a leaf,
under which `inject_mode` and `kind` were bound `_`. Under `CustomCredentialDef` that is: `OAuth2Config` (`token_url`,
`client_id`, `client_secret`, `scope`, `client_assertion`, `extra_params`), `ClientAssertionConfig::SpiffeJwt`
(`workload_api_socket`, `audience`, `svid_hint`; matched `Some(..) => {}, None => {}`), `EndpointRule`
(`method`, `path`), `AwsAuthConfig` (`profile`, `region`, `service`), `SpiffeAuthConfig::Jwt`
(`workload_api_socket`, `audience`, `inject_header`, `credential_format`, `svid_hint`), `CaptureConfig`
(`response_fields`, `request_nonce_fields`, `max_response_bytes`), `CaptureResponseField` (`path`,
`kind`, matched variant by variant since plan 97) and `RouteRateLimitConfig` (`requests_per_minute`,
`burst`). No field reachable from a credential route names a program or a path that runs:
`workload_api_socket` is a socket the proxy connects to as a client, `token_url` is a URL, and
`client_secret` is a credential reference resolved by `load_secret`. `agent` itself and the resolver-set
`agent_source` still stay `_`. Measured: adding a field to `SessionHooks`, `HooksConfig` or
`CustomCredentialDef` fails to compile with E0027 at its destructure (plan 68 P1-P3), as it did for the
14 structs of plan 47, and dropping one field from each of the eight leaf patterns gives one E0027 per
struct or variant (plan 85 P1-P8); the secondary structural guard
`agent_self_contained_destructures_have_no_rest_pattern` (28 types since plan 85; since plan 97 it also requires `InjectMode::` and `CaptureResponseFieldKind::` in the body and rejects `inject_mode: _` and `kind: _`, perturbation P2 of plan 97; over the
`let T {`, `Some(T {`, `for T {` and `T::Variant {` forms of the comment-free production code; a type
not found fails the test) catches the case E0027 cannot, a `..` added later (plan 68 P1b; plan 85 Pr). `CustomCredentialDef` stays class (d): no
field names a program; `credential_key` and `auth.client_secret` are credential references resolved by
`nono::keystore::load_secret`, which for a manager scheme (`op://`, `bw://`, `apple-password://`) runs
only its own fixed binary (`op`, `bw`, `bws`, `security`), never a path or command from the profile.
**Watch item:** core keystore defines `cmd://<name>` as a "supervisor command-backed credential
source"; today `load_secret_by_ref` refuses it and no nono-cli or nono-proxy code resolves it, so a
`cmd://` `credential_key` runs nothing in this fork. If a supervisor `cmd://` capture path is ever
absorbed from upstream, `credential_key` could run host code and its (d) class must be revisited; that
would NOT be caught automatically, because no field is added. Tests
`agent_self_contained_nested_exhaustive`, `agent_self_contained_session_hooks_refused` (each of
`session_hooks.before`, `session_hooks.after` and `hooks` named through both entry points; empty
`"session_hooks": {}, "hooks": {}` accepted), `agent_self_contained_custom_credentials_classified`. It is the FIRST validator after the typed deserialize in both parse entry points
(`parse_profile_text` with the path as the label, `parse_profile_bytes` with `bytes`), so it runs before
any base is read, before the ACL read, before capabilities are built and before anything is logged.
Its message is in section 5; it names a field path, never a value. Discovery tests ask, for every
hook-resolution site and every profile parse site in production code, whether an agent profile can
reach it, against reasoned allowlists that fail when stale:
`agent_self_contained_hook_sites_allowlisted` and `agent_self_contained_parse_sites_covered` (they
reuse the plan 24 production-region splitter). Other tests: `agent_self_contained_both_entry_points`
(a table of more than 25 rows through both entry points, every hook-shaped field in each OS block
included), `agent_self_contained_extends_refused`, `agent_self_contained_session_hooks_refused`,
`agent_self_contained_hooks_map_refused`, `agent_self_contained_packs_refused`,
`agent_self_contained_dynamic_token_refused`, `agent_self_contained_liam_shape_parses`,
`agent_self_contained_non_agent_unchanged`, `agent_self_contained_no_value_in_message`. The built binary refuses the three shapes, and the operator script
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
(`profile/mod.rs`) = `WORKDIR`, `TMPDIR`, `UID`, `HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`,
`XDG_STATE_HOME`, `XDG_CACHE_HOME`, `XDG_RUNTIME_DIR`, `NONO_CONFIG`, `NONO_PACKAGES`, plus a leading
`~` (exact and case-sensitive; a test compares the list with the `"$NAME"` literals in the body of
`expand_vars`). Anything else, in any string value OR object key of the profile (top level, the agent
block, every `platform_overrides.<os>` block), is refused at parse (`check_agent_templates`,
over `serde_json::to_value(profile)`; a serialisation error refuses too): a bare `$NAME` outside the
list, any `${...}`, and any `%NAME%` (`%[A-Za-z_][A-Za-z0-9_]*%`; a `%20`-style escape, whose name
starts with a digit, is not a token). The classifier (`non_builtin_template_tokens`, `policy.rs`)
drives `substitute_vars` itself with a recording lookup, so tokenisation is the expander's own and
never reads the environment. Second line of defence: for an agent profile `expand_profile_path`
(`capability_ext.rs`) refuses a non-built-in template before any lookup and never calls
`expand_env_vars`, so even `$HOME` in an agent profile is nono's validated home, not a raw `HOME`
environment variable. All 8 callers pass `profile.agent.is_some()`, and `expansion_sites_allowlisted`
fails on any new production caller of `policy::expand_env_vars` (14 reasoned entries).

Display, for ALL profiles: a path template that reads the environment is printed as the TEMPLATE in
warn, info and debug lines and in errors, never as the expanded value (`profile_path_display`,
`capability_ext.rs`; `shield_env_template`). Built-in-only templates keep the expanded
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
2026-10-23).** `Profile.agent_source` (`profile/mod.rs`, never serialised) records the canonical
file that authored the block; only the resolver sets it. For a launcher, when the named file declares an
agent block, `locate_agent_profile_file` (`profile/mod.rs`) requires, for an explicit file, an
ABSOLUTE path as typed (`liam.json`, `.\liam.json`, `sub/liam.json`, `\x.json` and `C:x.json` are
refused); that the leaf is a regular file and not a symlink, junction or reparse point; that its
immediate parent directory is not a link; and that the canonical path is not under the package store
and no link resolves into it. `validate_agent_profile_location` (`profile/agent.rs`, called at both
launch sites right after `resolve_run_agent_launch`) then refuses a profile that lies under the
session's working directory or under any Write or ReadWrite directory grant, or equals a Write or
ReadWrite file grant (component comparison on canonical paths, never string prefixes), and refuses a
block with no recorded source. Agent launches exist only on Windows, so the ACL layer below is
Windows-only (`profile/agent_acl.rs`).

For an EXPLICIT-FILE agent profile on Windows the rule is stricter and fixed:

1. The canonical parent must be exactly `C:\ProgramData\nono\profiles` (the known-folder ProgramData
   path, never an environment variable; `agent_profile_home` and `parent_is_home` in
   `profile/agent_acl.rs`, cited by symbol: the plan-53 line numbers were stale, R5-C-IN-09). No other
   directory is accepted, however it is locked down.
2. The file's owner, and the owner of the directory and of every ancestor to the volume root, must be
   SYSTEM, Administrators or TrustedInstaller (an owner holds an implicit WRITE_DAC).
3. On the file and on the directory, no trustee other than SYSTEM, Administrators and TrustedInstaller
   may hold any write-class right (`OBJECT_WRITE_CLASS`, `agent_acl.rs`: write data and add file,
   append and add subdirectory, write EA, delete child, write attributes, DELETE, WRITE_DAC,
   WRITE_OWNER, generic write and generic all), so other trustees may read and execute only; any
   CREATOR OWNER or OWNER RIGHTS allow ACE is refused outright. Inherit-only ACEs are skipped, deny
   ACEs are ignored (stricter), and a missing DACL, a NULL DACL or an unsupported ACE type is refused.
4. On every ancestor, no non-admin trustee may hold DELETE, WRITE_DAC, WRITE_OWNER, generic write,
   generic all or FILE_DELETE_CHILD; ADD_FILE, ADD_SUBDIRECTORY, WRITE_EA and WRITE_ATTRIBUTES are
   tolerated because stock `C:\` and `C:\ProgramData` grant them to Users and they cannot rename,
   delete, re-ACL or re-own a link already in the chain (`agent_acl_live_stock_ancestors_accepted`).
   Since plan 126.1-56 this is the ONE Ancestor rule shared with the receipt sink:
   `classify_owner_dacl(_, Ancestor)` delegates to `receipt_sink::classify_ancestor_sddl` over
   `receipt_sink::REACL_OR_DELETE_CLASS` (agent_acl's own `ANCESTOR_WRITE_CLASS` definition is gone;
   test `ancestor_rule_single_implementation`).
5. ONE handle: the file is opened once (`FILE_SHARE_READ` only, `FILE_FLAG_OPEN_REPARSE_POINT`), a
   reparse or non-regular result is refused, the handle's final path (`nono::final_path_of_handle`, since
   plan 126.1-55; agent_acl's own copy is deleted) must equal the canonical path, the owner and DACL are
   read from that handle, and the profile text is read from that same handle (`open_and_check` in
   `profile/agent_acl.rs`, cited by symbol, R5-C-IN-09). Since plan 126.1-55 (R5-B-CR-01 class) nothing
   in the profile chain is read by path any more: the profile DIRECTORY's owner and DACL are read through
   a no-follow handle (`nono::open_directory_no_follow_read`, then `nono::owner_dacl_sddl_of_file`; a
   failure is a refusal with the remedy), and the ancestors through `nono::walk_ancestors_no_follow`
   (`check_ancestors`), so a junction at any component is refused and named
   (`cannot read it without following a link: ...`; test `agent_acl_ancestors_walk_refuses_junction`;
   secondary guard `agent_acl_profile_dir_read_by_handle`). The walk needs an absolute LONG-FORM path; an
   8.3 component fails closed. The resolver re-parses that text and refuses if the re-parsed agent block
   differs from the first parse. One rights classifier serves the file and the directory
   (`classify_owner_dacl`). A cloud-placeholder (OneDrive) file or directory is a reparse point and is
   refused.

Refusals always carry the setup instruction (section 5), and since plan 126.1-43 an ANCESTOR that fails the
rule is named, with a remedy for that object (R3-B-WR-05).

**Operator setup** (once, from an ELEVATED PowerShell). `C:\ProgramData\nono` ITSELF must meet the
ancestor rule (points 2 and 4 above), not only `C:\ProgramData\nono\profiles`. `C:\ProgramData` lets
Users create subfolders, and a folder a user creates there is OWNED BY THAT USER. A non-elevated
supervisor that finds no `C:\ProgramData\nono` creates it (`create_dir_all` of the sink's parent), so a
host on which any receipt-emitting nono session ran before this setup has a user-owned
`C:\ProgramData\nono`. The ancestor rule then refuses every explicit agent profile, correctly (that owner
could rename `profiles`), and the earlier instruction, which only locked `profiles`, did not clear the
refusal. On such a host:

1. and 2. **Run the 13-line block of "Receipt sink" at the end of this section, as printed, in that
   order.** It hardens `C:\ProgramData\nono` (`takeown /F 'C:\ProgramData\nono' /A`, then
   `icacls 'C:\ProgramData\nono' /reset` (since plan 126.1-79, so an explicit foreign ACE on the parent
   does not survive), then
   `icacls 'C:\ProgramData\nono' /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX"`,
   then `icacls 'C:\ProgramData\nono' /grant "*S-1-5-32-545:(CI)(WD,AD)"`; Users keep create-file and
   create-subdirectory, which the ancestor rule tolerates, so the non-elevated supervisor can still
   create `receipts` and the session directories) AND brings `C:\ProgramData\nono\receipts` to the
   hardened shape, in a freeze-first order: link checks, create, FREEZE the existing records, list
   skipped links, only then the four parent commands, then the four sink commands. **Withdrawn
   (R5-C-IN-01, plan 126.1-58):** the plan-53 order "step 1 (the parent) then step 2 (the sink)". Its
   `icacls ... /inheritance:r /grant:r ...(OI)(CI)...` on the parent re-propagated the parent's new
   inheritable ACEs to a user-created legacy `receipts` and its records BEFORE the freeze copied their
   inherited ACEs, so it changed those records' effective access (narrowing it) and the "effective
   access unchanged" promise was false in that flow. **Withdrawn (R4-B-CR-01, plans 126.1-45 to 126.1-47):** the earlier step 2,
   `icacls C:\ProgramData\nono\receipts /grant "*S-1-5-32-545:(OI)(CI)(M,WDAC,WO)"`, gave every local
   user modify, WRITE_DAC and WRITE_OWNER on the sink and, through inheritance, on every chain file
   created under it. Another local user could then re-ACL the sink and delete or rewrite any session's
   records (measured: `other_user_sink_mask=0x001f01bf` on that shape, section 1). Do not run it; a sink
   that has it is classified Legacy and the commands below replace it.
3. Create `C:\ProgramData\nono\profiles` (the elevated shell makes Administrators the owner) and lock it
   down with
   `icacls C:\ProgramData\nono\profiles /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX"`
   (SYSTEM full, Administrators full, Users read and execute, no CREATOR OWNER entry, and the directory
   must not be a reparse point).
4. Copy the profile in from the same elevated shell so the file inherits the locked ACL and an
   Administrators owner, and pass its absolute path to `--profile`. A profile created from a
   non-elevated shell is refused.

`C:\` and `C:\ProgramData` are system directories: the code never prints `takeown` for a volume root or a
direct child of it; it prints a read of the directory's ACL and says to restore the stock owner and ACL.
The commands of steps 1, 2 and 3 are what the code prints (`setup_hint`, `ancestor_setup_hint`,
`sink_setup_block`) and what `agent_acl_ancestor_hint_*`, `sink_setup_block_matches_file`,
`sink_setup_block_order` and `ancestor_hint_no_duplicate_commands` pin. On the operator's own host
`C:\ProgramData\nono` was already owned by Administrators with a protected DACL when plan 126.1-43
inspected it read-only, so the live effect of steps 1 and 2 is exercised on scratch trees only (the
plan 126.1-44 and plan 126.1-53 operator UATs, recorded in `126.1-UAT.md`). Tests: `agent_origin_*` (15 with the plan 27
tests), `agent_acl_operator_exact_acl_accepted`, `agent_acl_default_inherited_programdata_acl_refused`,
`agent_acl_user_owned_refused`, `agent_acl_creator_owner_present_refused`,
`agent_acl_users_modify_refused`, `agent_acl_users_write_dac_alone_refused`,
`agent_acl_ancestor_users_delete_refused`, `agent_acl_null_dacl_refused`,
`agent_acl_resolver_enforces_for_explicit_agent_profile`, and the ignored live tests
`agent_acl_live_user_created_programdata_dir_refused` and `agent_acl_live_stock_ancestors_accepted`.

**Residuals of the location rule (plan 126.1-25).**

- A UserProfileDir-origin agent block (the `profiles` folder of the nono config directory,
  `user_profile_dir`, `profile/mod.rs`) may come from a directory a previous session could write: the link rules and the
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
- The ancestor check is a point-in-time read (since plan 126.1-55 through no-follow handles, not by
  path); an administrator changing an ancestor ACL after the check is out of scope.

The profile also needs an active filtering proxy whose allowlist is non-empty and covers every
`inject_on` service (`network.allow_domain` or a `network_profile`). The TTL cap of 86400 s is a nono
choice (`MAX_KEY_TTL_SECONDS`, `profile/agent.rs`).

#### Receipt sink

This is the receipt-sink part of the operator setup (steps 1 and 2 of "Operator setup" above), and the
section that the sink-specific hint (`sink_hint_text`: "See proj/AGENT-KEY-SESSION-CONTRACT.md section
6.4 'Receipt sink'") and the agent-session refusal (section 5) point to. Rewritten by plan 126.1-71 for
plans 126.1-55 to 126.1-58 (R5-B-CR-01, R5-B-IN-01, R5-B-IN-05, R5-C-IN-01), and by plan 126.1-88 for
plans 126.1-73 to 126.1-79 (R6-B-WR-01, R6-B-WR-03, R6-B-WR-04, R6-B-IN-01, R6-B-IN-02, R6-B-IN-04,
R6-B-IN-05, R6-C-IN-05). This host's real sink has been in the administrator-built Hardened form since the
operator ran the (then 12-line) block on 2026-10-26 (`ae3aca3b`, `real_sink_verdict=Hardened(None)`).

**The hardened shape.** The leaf predicate is `classify_sink_sddl`, over the sink's owner, DACL and
EVERY label ACE read through a holding handle; the verdict also covers the whole ancestor chain
(section 1, "Where the verdict comes from"). A sink is Hardened only if ALL of this holds:

- the path, and every component above it, is a real directory: no junction, symbolic link or other
  reparse point anywhere (`Err`, never classified), and every component's final path equals the walked
  path, compared by component on the long-form spelling;
- the DACL is protected (its flags are exactly a combination of `P`, `AI` and `AR` and include `P`, so a
  NULL DACL is never hardened);
- every allow ACE is for SYSTEM, Administrators or TrustedInstaller (any rights), or for `BUILTIN\Users`
  with exactly `HARDENED_SINK_USERS_RIGHTS` = `0x001200AF` (list, traverse, read attributes and extended
  attributes, read control, synchronize, add file, add subdirectory) and NO inheritance flags, or is a
  non-inheritable OWNER RIGHTS ACE with at most read and traverse; an unknown ACE type is Legacy; deny
  ACEs never disqualify; every trustee is alias-normalized first (`SY`, `BA`, `BU`, `OW`, `WD`, `AU`,
  `IU`, `CO`);
- the owner is SYSTEM, Administrators or TrustedInstaller, OR its implicit rights are capped by that
  OWNER RIGHTS ACE AND it is the CURRENT user (another user's capped sink is Legacy, reason
  `ForeignOwner`; R5-B-CR-01 fix 2). **An owner change disables the cap** (R6-B-IN-01, R6-C-IN-05):
  Windows makes the explicit OWNER RIGHTS ACE inherit-only, so a re-owned writer-created sink reads
  `Legacy(Descriptor)` until the block below runs; the block, and every fixture that builds a sink, sets
  the owner BEFORE the DACL. **That "current user" clause is the writer and guard path's rule only.**
  `nono receipt verify` uses no reference account (plan 126.1-90, R7-B-WR-02; section 4): there a capped
  sink whose owner is not SYSTEM, Administrators or TrustedInstaller is `Legacy(ForeignOwner)` for every
  verifier, its owner included, so a user-owned sink never verifies Hardened;
- there is no CREATOR OWNER ACE, and every label ACE, whatever its flags, is at least Medium and carries
  `NO_WRITE_UP` (R5-B-IN-01; since plan 126.1-73, R6-B-WR-03, no inherit-only or inheritable exemption);
- every ancestor passes the Ancestor rule: owned by SYSTEM, Administrators or TrustedInstaller, and no
  other trustee holds any right in `REACL_OR_DELETE_CLASS` (re-ACL, re-own, delete, delete-child,
  generic write, generic all). Stock `C:\` and `C:\ProgramData` pass; a `C:\ProgramData\nono` created by
  a non-elevated supervisor is owned by that user and fails, which makes the sink
  `Legacy(UntrustedAncestor)` until the block below hardens the parent. (The Ancestor rule skips
  inherit-only ACEs, which is why the stock CREATOR OWNER `(OI)(CI)(IO)` ACE on this host's real
  `C:\ProgramData\nono` does not fail it; the broad rule below is a separate test.)
- **the broad rule, separately, over the sink AND every walked ancestor** (plan 126.1-73, R6-B-IN-02): a
  Legacy sink whose own DACL or any walked ancestor grants Everyone, Authenticated Users, Users or
  Interactive a right in `REACL_OR_DELETE_CLASS` is refused with no write (section 1, section 5).

The rule is the table `crates/nono-cli/src/sink_rule_rows.txt` (34 `sink`, 17 `ancestor`, 16 `broad`
and 9 `guard` rows since plans 73 and 75), driven through the CLI and the broker. The DACL part admits no non-trusted principal with
WRITE_DAC, WRITE_OWNER, DELETE or FILE_DELETE_CHILD (asserted at compile time against
`HARDENED_SINK_USERS_RIGHTS`), and since round 6 the chain rule extends that to every ancestor; but no
DACL can revoke a handle opened before the sink reached this shape (section 8, "retained handles"). The
writer needs only `HARDENED_SINK_WRITER_REQUIRED_RIGHTS` (add file, add subdirectory, traverse, read
attributes, read control, synchronize, and since plan 126.1-56 `FILE_LIST_DIRECTORY`, the holding open's
data right), a subset of the Users mask. Two concrete forms satisfy the predicate: the
administrator-built sink below (owner Administrators, three protected ACEs: SYSTEM and Administrators
full and inheritable, Users `0x001200AF` not inheritable; measured as `hardened_ba` by the operator
UAT), and the sink the writer creates itself (owner the creating user, four protected ACEs: the same
three plus OWNER RIGHTS read/traverse, so the creating user holds no WRITE_DAC; measured as
`hardened_ow`, section 1). **The writer-created form passes the leaf rule for its creator only, and
only on the writer path:** for any other user's writer it is `Legacy(ForeignOwner)`, and for `nono
receipt verify` it is `Legacy(ForeignOwner)` for EVERY verifier, the creator included (plan 126.1-90), so
its creator's verified sessions exit 2 with `provenance: legacy-sink`. Only the administrator-built form
verifies Hardened; on any host whose receipts are verified, an administrator should bring the sink to
that form. **Corrected (R6-B-WR-01):** the plan-71 wording "Hardened for
its creator" holds only under an already-trusted parent. A writer-created sink under a writer-created
parent (a fresh host) is `Legacy(UntrustedAncestor)` for its creator too, and the second user's case is
`Legacy(ForeignOwner)`; on both, since plan 126.1-75, non-agent sessions write unguarded with the
LegacyUnguarded warning (below).

**The writer creates a missing sink by itself.** When `C:\ProgramData\nono\receipts` does not
exist, `create_missing_sink` (shared by the guard, the agent path and, mirrored, the broker) creates its
parent with `create_dir_all`, holds that parent no-follow and checks its final path (plan 126.1-74,
R6-B-IN-04; section 1), and then creates the sink atomically with the hardened entries
(`hardened_sink_entries`, through `create_dir_with_protected_dacl`). The resulting verdict depends on the
parent: Hardened under an administrator-owned parent, `Legacy(UntrustedAncestor)` under a parent the
writer just created. `ERROR_ALREADY_EXISTS` from a
concurrent creator returns to the caller, which takes the FULL verdict of whatever is there: a racing
directory is classified, never adopted (tests `race_classified_not_adopted`,
`agent_missing_sink_race_no_descriptor_write`). The writer never holds WRITE_DAC, WRITE_OWNER, DELETE or
FILE_DELETE_CHILD on a sink it created (tests `ensure_sink_guarded_creates_missing_sink_hardened`,
`ensure_sink_guarded_hardened_writes_nothing`). The base is the OS known folder in long form, never the
`%PROGRAMDATA%` text (`resolve_sink_base`, plan 126.1-57, R5-B-WR-05; test
`resolve_sink_base_returns_known_folder`: `c:\programdata`, `\\?\C:\ProgramData` and the 8.3 spelling
all return exactly the known folder, and a %TEMP% junction to ProgramData is refused by validation).

**Agent sessions refuse a Legacy sink; non-agent sessions are warned, refused on a broad grant, and the
Low-IL arms are refused.** An existing sink in any other shape is Legacy. **Withdrawn (R6-B-WR-01):**
the plan-71 sentence "Non-agent sessions keep working on it (the phase-118 DENY ACE and label path)". It
was false on the capped sinks a non-elevated writer cannot re-ACL (a writer-created sink under a
writer-created parent, `UntrustedAncestor`; another user's capped sink, `ForeignOwner`): the guard's
writes failed there and no receipt was written. What holds since round 7, for non-agent sessions, the
daemon and the broker:
- on `Legacy(ForeignOwner)` and `Legacy(UntrustedAncestor)` with labels passing the label rule, the
  receipt is written UNGUARDED (no descriptor write) with the LegacyUnguarded warning and remedy (section
  5), per plan 75's measured W13 decision (every WriteRestricted and AppContainer attempt denied on that
  shape); whoever owns the sink or controls an ancestor of it can rename or delete those records;
- on every other Legacy shape the guard writes the DENY ACE and the Medium `NO_WRITE_UP` label and reads
  the label back (plan 74), while the sink and its parent are held, with the residual that a
  `WriteRestricted` child can delete chain files there that are no longer held (section 1, section 8);
  a guard that cannot write keeps the D-04 degrade (LegacyGuardFailed);
- the `BrokerLaunch` (PTY) and `LowIlPrimary` arms are refused on every sink that is not Hardened (W6);
- each process logs the Legacy warning once per sink path (section 5); and a Legacy sink with a broad
  grant on itself or on any walked ancestor is refused for every session with the BroadGrant hint and no
  write.
An agent session is refused before the mint with the setup block below (`ensure_hardened_sink`, section
5). On this host the real sink was Legacy BEFORE 2026-10-26 (read-only `sink_acl_shape_live_readonly`:
`real_sink_verdict=Legacy(Descriptor) sink=C:\ProgramData\nono\receipts`) and has been Hardened since the
operator's migration (`real_sink_verdict=Hardened(None)`, `ae3aca3b`), so agent sessions are no longer
refused here for the sink.

**Setup commands** for `C:\ProgramData\nono\receipts`, exactly as `sink_setup_block` prints them and
as committed in `crates/nono-cli/src/sink_setup_block.txt` (test `sink_setup_block_matches_file`, for the
plain and the `\\?\` spelling; the broker's `broker_setup_block_matches_cli` checks the broker against the
same file). Run them in an ELEVATED PowerShell, one line at a time, in this order:

```powershell
Get-Item -LiteralPath 'C:\ProgramData\nono' -Force -ErrorAction SilentlyContinue | Where-Object { $_.Attributes -match 'ReparsePoint' } | ForEach-Object { throw ('stop: ' + $_.FullName + ' is a link or reparse point; run none of the remaining lines') }
Get-Item -LiteralPath 'C:\ProgramData\nono\receipts' -Force -ErrorAction SilentlyContinue | Where-Object { $_.Attributes -match 'ReparsePoint' } | ForEach-Object { throw ('stop: ' + $_.FullName + ' is a link or reparse point; run none of the remaining lines') }
New-Item -ItemType Directory -Force -Path 'C:\ProgramData\nono\receipts' | Out-Null
Get-ChildItem -LiteralPath 'C:\ProgramData\nono\receipts' -Force | Where-Object { -not ($_.Attributes -match 'ReparsePoint') } | ForEach-Object { icacls $_.FullName /inheritance:d /Q }
Get-ChildItem -LiteralPath 'C:\ProgramData\nono\receipts' -Force | Where-Object { $_.Attributes -match 'ReparsePoint' } | ForEach-Object { 'skipped link (not frozen): ' + $_.FullName }
takeown /F 'C:\ProgramData\nono' /A
icacls 'C:\ProgramData\nono' /reset
icacls 'C:\ProgramData\nono' /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX"
icacls 'C:\ProgramData\nono' /grant "*S-1-5-32-545:(CI)(WD,AD)"
takeown /F 'C:\ProgramData\nono\receipts' /A
icacls 'C:\ProgramData\nono\receipts' /reset
icacls 'C:\ProgramData\nono\receipts' /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)(F)" "*S-1-5-32-544:(OI)(CI)(F)" "*S-1-5-32-545:(RD,X,RA,REA,RC,S,WD,AD)"
icacls 'C:\ProgramData\nono\receipts' /setintegritylevel M
```

What each does, in order (plan 126.1-58, R5-B-IN-05, R5-C-IN-01; plan 126.1-79, R6-B-WR-04, R6-B-IN-05):
1. and 2. STOP if the parent or the sink is a link or any reparse point (`throw`). These test the
   `ReparsePoint` attribute.
3. Create the sink if missing.
4. FREEZE every existing direct child (chain files and per-session directories) that is not a reparse
   point: its inherited ACEs are copied to explicit ones (`/inheritance:d`), so its effective access does
   not change when any ACL above it changes. **Since plan 126.1-79 (R6-B-IN-05) the filter tests the
   `ReparsePoint` attribute, so HARD-LINKED records are frozen too;** only reparse-point children
   (junctions, symbolic links) are skipped (an elevated `icacls` without `/L` would act on a link's
   target). **Side effect (plan 126.1-90, R7-B-IN-02):** a DACL belongs to the file, not the name, so
   freezing a hard-linked record also freezes the same file under its other names, wherever they are;
   on a pre-hardening sink an unprivileged planter can therefore choose a file outside the sink that the
   elevated freeze converts (its effective access does not change at that moment). The block's note
   says so, verbatim: `hard-linked records are frozen too, and freezing one also freezes the same file
   under its other names, wherever they are (a DACL belongs to the file, not the name); only
   reparse-point children (junctions, symbolic links) are skipped and listed, never frozen.` No command
   line changed (`sink_setup_block.txt` is unchanged since `fbc0312a`). **Withdrawn:** the `-not $_.LinkType` filter, which in PowerShell 5.1 also skipped every
   hard-linked record (`LinkType = HardLink`), measured live (perturbation P3 of plan 79: the hard-linked
   record stayed `D:AI(...;ID;...)`).
5. List each skipped reparse point (`skipped link (not frozen): <path>`).
6. to 9. Harden the PARENT: `takeown`, then **`/reset` (since plan 126.1-79, R6-B-WR-04)**, then the
   protected three-ACE DACL, then Users create-file and create-subdirectory. `/inheritance:r` drops only
   inherited ACEs and `/grant:r` replaces only the named SIDs, so without `/reset` an explicit foreign ACE
   on the parent survived every printed line; `/reset` runs with Administrators as owner and after the
   freeze. It has no `/T`: it rewrites only the parent's own ACL, and its inheritable ACEs still
   propagate to inheriting children, as the next line's do. These four lines are omitted when the parent
   is a system directory (a volume root or a direct child of one; then the block has 9 lines and a note
   says no ownership or ACL change is printed for it). They come AFTER the freeze, so they cannot change
   an existing record's effective access.
10. to 13. Give the sink to Administrators, reset its ACL, set the three-ACE protected DACL, and set its
   label to Medium (replacing any Low label; the Medium label carries `NO_WRITE_UP`).

**Existing records are frozen first, never moved, rewritten or deleted, and because the freeze runs
before any parent or sink re-ACL, their effective access is unchanged** (test `sink_setup_block_order`:
every step matched exactly once and strictly in this order, the parent `/reset` included, and the only
per-child `icacls` carries the attribute filter; perturbations P1 and P2 of plan 58, P1 and P2 of plan 79,
which fail the CLI and the broker block separately; tests `ancestor_commands_reset_second`,
`freeze_filter_by_attribute`). **Measured live, non-elevated, on the printed text (plan 79,
`parent_lines_clear_foreign_ace_live`, each printed line run through `powershell -EncodedCommand`):**
from 5 starting states (an explicit Guests `(OI)(CI)F`, Everyone `(OI)(CI)M`, Authenticated Users
`(OI)(CI)(W,DE)`, Interactive `(OI)(CI)(WDAC)`, and this host's real `legacy_real` parent with CREATOR
OWNER `(OI)(CI)(IO)F`), the printed parent lines leave no ACE for that principal and pass
`classify_ancestor_sddl`, ending in the same DACL
`D:PAI(A;CI;DCLC;;;BU)(A;OICI;0x1200a9;;;BU)(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)`
(`parent_lines_live foreign_ace_removed=true ancestor_rule_ok=true rows=5`); the round-6 lines without
`/reset` kept every one of those ACEs (`parent_lines_control ... foreign_ace_kept=true`, four of them
failing the Ancestor rule). Limit: `takeown /A` needs elevation, so the test substitutes the
Administrators owner in the SDDL; the elevated half (`takeown` plus `/reset` on a real user-precreated
parent carrying an explicit foreign ACE) is proven by the sixth UAT run (2026-10-27): block R7-A ran
clean (`takeown` SUCCESS twice, every icacls `Failed processing 0 files`), after which the scratch sink
read `sink_verdict=Hardened(None)` and the ancestor walk read
`acl_scratch outcome=accepted sink_ok=true` (refused before the block). The freeze was
measured too (`freeze_hard_link_live hard_link_frozen=true plain_frozen=true`, only the junction listed),
and a record frozen by the printed line has exactly the frozen-legacy shape that verify reports as
`LEGACY`, `legacy-unprotected` (`verify_record_frozen_by_printed_block_is_legacy`; section 4).
**Owner first:** the block sets the owner (`takeown`) before the DACL on both the parent and the sink;
an owner change AFTER a DACL write makes OWNER RIGHTS inherit-only (section 1). The path is single-quoted with any `\\?\`
prefix removed; a path holding a quote (ASCII or Unicode), a bracket or a control character is refused,
not escaped (`command_path_text`). Every sink-related refusal and hint prints the same block for the
sink in question, followed by the terminator line (section 5). The block's NOTES are prose and are
printed before the header, never on a command line:
- `If a line stops with an error, run none of the remaining lines; inspect the path it names first.`
  (a `throw` stops only its own pasted line);
- the freeze-first effect, including the hard-link side effect above (since plan 126.1-90);
- `These commands cannot revoke a handle another user opened on the sink or a record before they ran;
  end those sessions before relying on the hardened shape.`;
- a sink an administrator did not create may instead be replaced by a fresh one (rename the old sink,
  keep it, and let a fresh `receipts` be created hardened), which is the operator's choice; the commands
  harden it in place.

Measured: the block's first five lines on a user-owned %TEMP% tree with a record and a junction child
(plan 126.1-58 scratch probe): the freeze processed 1 file and skipped the junction, the listing printed
it, `record_frozen=True`, `link_target_unchanged=True`; with the sink as a junction the second line threw
`stop: ...\receipts is a link or reparse point; run none of the remaining lines`. The parent and sink
lines need elevation; they were exercised (in their 12-line form) by the round-6 operator UAT, and the
13-line form is exercised by the round-7 operator UAT, `scripts/uat-126.1-r7-sink.ps1` (block R7-A, on a
scratch sink whose parent carries an explicit foreign ACE, with a seeded legacy record; the harness
derives the line count from `sink_setup_block.txt` and prints the block only when it equals the code's
block from three sources). The round-5 and round-6 harnesses `scripts/uat-126.1-r5-sink.ps1` and
`scripts/uat-126.1-r6-sink.ps1` are RETIRED (plan 126.1-86): each is a stub that exits 3 and points at
`scripts/uat-126.1-r7-sink.ps1`. Tests: `sink_setup_block_matches_file`,
`sink_setup_block_order`, `sink_setup_system_parent_omitted`, `ancestor_hint_no_duplicate_commands`,
`sink_setup_commands_shape`, `agent_acl_remedy_parses_in_powershell` and `sink_hint_parses_in_powershell`
(PowerShell 5.1's own parser, with a command allow-list widened only by `Get-Item` and `Where-Object`).

**Round 8: the r7 harness is amended in place, not retired (plans 126.1-92, -93, -96; R7-C-CR-01,
R7-C-WR-01, R7-C-WR-03, R7-C-IN-01, R7-C-IN-02, R7-C-IN-07).** `scripts/uat-126.1-r7-sink.ps1` stays the
live harness (no r8 file); its header carries a round-8 paragraph and the paste order. What changed,
each with what proves it:
- **The real tree is pinned at prepare and the check spans every block.** prepare saves its start
  snapshot (`Save-UatPinnedSnapshot`, `%TEMP%\uat-126.1-<h>-real-pinned.txt`, UTF-8 without BOM, keyed by
  the SHA-256 of its text; `Read-UatPinnedSnapshot` refuses a missing, unreadable, mis-keyed or altered
  pin), stores `real_pinned_sha256` in its state and prints `real tree pinned at prepare: sha256=<hex>`
  with `Note this hash; verify and cleanup print it again.` verify and cleanup add the row
  `real_tree_untouched_since_prepare`, a STRICT compare against that pin (any field of any entry, a new or
  removed entry included, FAILs) that spans every elevated block pasted since prepare (R7-A, R7-P, R7-B,
  R7-S, R25-Z, and R7-Z for cleanup), through one function, `Invoke-UatSpanCheck`; the per-phase row
  stays as a second row. Each phase also runs `span_positive_control` (`Invoke-UatSpanPositiveControl`):
  the pin compared with itself must PASS, and with one synthetic field changed and with one synthetic
  entry added must FAIL. The row records whether nono-agentd was seen at prepare, and the harness
  forbids any real-sink writer (nono-agentd, any `nono run`, the sandbox-the-tools PreToolUse hook) from
  prepare until cleanup ends. Proof, on a fake `%TEMP%` tree only (`-SelfTestSpan`, Windows PowerShell
  5.1): the pinned row FAILs naming `acl-target.txt: sddl` while the round-7 per-phase pair and the
  swapped-baseline variant both PASS (perturbations P1 to P3 of plan 96 each RED). **The real-tree rows
  have no live run yet; plan 99's operator UAT is their first.**
- **Every delete is link-safe.** Every delete in blocks R7-Z and R25-Z, and req-end-25's non-elevated
  scratch delete, is the library's `Format-LinkSafeDelete` line: a `Get-Item` re-read at paste time, a
  refusal on a reparse point or a non-directory, a non-descending walk that re-checks each directory
  before it enumerates it and UNLINKS every nested reparse point, then `Directory.Delete(p, true)` and a
  still-exists check; no `try`/`catch`, no `SilentlyContinue`, no `cmd`, and no recursive `Remove-Item`
  anywhere in the two harnesses. The pre-unlink walk was added because `Directory.Delete(p, true)` alone
  fails non-elevated on a nested junction (`Access to the path 'j' is denied.`, measured on 5.1 and pwsh
  7.6; plan 93 decision). `-WhatIfPaths` prints R7-Z as `one Format-LinkSafeDelete line (link-safe,
  paste-time re-checked, never a recursive Remove-Item) per existing scratch root (0 of 3 exist now), plus
  one for the symlink root and each validated residue path` (plan 96).
- **Every transcript is bound to this run.** prepare clears this harness's earlier block files,
  transcripts and pin (`Clear-UatBlockArtifacts`) and draws a per-run nonce (`New-UatNonce`); each block
  writes the nonce and a `ps_version`/`edition` stamp after `Start-Transcript` (`Write-ElevatedBlock`), and
  every transcript row (`Test-UatTranscriptRow`) requires the file, no error record, THIS run's nonce and a
  stamp naming an exercised shell (`Test-UatShellExercised`; `UatExercisedShells` = `Desktop 5.1`,
  `Core 7.6`). R25-Z's transcript is checked against the nonce req-end-25 wrote to
  `%TEMP%\uat-126.1-req-end-25-state.json`.
- **Every check row is logged.** Both harnesses write every check row, WARN row and RESULT line to the
  phase log (`Set-UatCheckLog`, `Write-UatWarn`, `Write-UatResult`).
- **The 8.3 row is honest.** Row (2) no longer claims the 8.3 spelling; row (2a), `(2a) 8.3 spelling
  refused`, PASSes when the 8.3 row was refused, WARNs when it was SKIPPED (the 8.3 spelling is then NOT
  proven on that host) and FAILs when absent. Row (1) requires exit 0 and `sink_hardened` true; the
  `verify_e2e_control` row requires `sink_hardened=false` and `exit=2` (plan 97 prints both, on the
  control's user-owned scratch sink).
- **req-end-25's rows measure what they name.** The write-class row requires `write_dac_denied`,
  `delete_denied`, `rename_denied` and `end_create_denied` each exactly `true`, and the token-arm row
  requires exactly `Some(WriteRestricted)`. req-end-25 was not run live by plan 96; plan 99's operator
  run is its live proof.
- **The round-5 live helpers are refused under the real nono (plan 126.1-92, R7-C-WR-03).**
  `sink_acl_probe_live_root` and `sink_acl_seed_legacy` both start with `r5_root_from_env`, which refuses
  an elevated token and runs `NONO_R5_SINK_ROOT` through the same decision as the r6/r7 helpers,
  `r6_sink_decision` (now with the variable name as its first parameter), before any verdict read or
  chain-file write. `r5_root_decision_refuses_real_nono` (non-ignored) refuses 8 spellings on this host,
  verbatim rows `real`, `receipts`, `dotdot`, `verbatim`, `mixed_case`, `verbatim_unborn_tail`, `short`
  (`C:\PROGRA~3\nono`) and `verbatim_short`, and accepts a fresh tempdir; the verbatim (`\\?\`) rows are
  refused through `nearest_existing_form` (an existing ancestor is canonicalized), not the as-written
  compare. `under_by_component_ci_folds_case` pins the comparator. The class is covered by a self-scan,
  `env_roots_routed_through_decision`: every `NONO_*` env root read in `sink_acl_probe_tests.rs` (6 found:
  `NONO_R5_SINK_ROOT`, `NONO_R6_SINK`, `NONO_R7_SYMLINK_ROOT`, `NONO_R7_SINK`, `NONO_R7_EXPECT`,
  `NONO_R7_ALLOW_TEMP`) must be an `ENV_ROOTS` row whose validator reaches `r6_sink_decision`, or a
  `DYNAMIC_ENV_READERS` row for a non-literal name; a stale row fails. Perturbations P0 to P2 of plan 92
  each RED.
- **The shared library's self-test** (`scripts/uat-126.1-common-selftest.ps1`) has 46 rows since plan 93
  (P1, P2, D1, D1b, D2, D2-nocheck, R1-readonly, E1, E1b, N1, L1, C1, G3-cleanup among them). Measured:
  Windows PowerShell 5.1.26100.9711 Desktop, full run, exit 0; pwsh 7.6.7 Core and 5.1, `-Only D`, exit 0
  (D1, D1b, D2, D2-nocheck). Its own cleanup asserts every link's final target is under the run's
  `%TEMP%` root before any delete and never deletes recursively through a link. Limits are in section 8.

**Residuals of the migration (accepted):**
- Records written BEFORE plan 126.1-45 keep their creation ACL after the freeze. On a user-owned
  legacy sink that ACL gave the writing user full control through CREATOR OWNER, which includes DELETE
  on the file, and a `WriteRestricted` child's restricted pass does not check DELETE; so a same-user
  child may still delete such a pre-upgrade record after the migration (shape `legacy_real`, plan
  126.1-46; the migration does not change it, by design: it never rewrites a record). Chain files
  written since plan 126.1-45 carry their own protected DACL and are not deletable by the child once
  the sink is hardened.
- Retained handles: the commands cannot revoke a WRITE_DAC, WRITE_OWNER or DELETE handle that another
  process opened on the sink, its parent or a record BEFORE they ran (premise 3 of plan 126.1-54,
  measured); see section 8.
- The admin-side TOCTOU between the link checks (lines 1 and 2) and the `icacls`/`takeown` lines: a
  user who swaps the parent or the sink for a link AFTER the check and before the re-ACL gets the
  elevated commands applied to the link's target; see section 8.
- The parent `/reset` has no `/T` (plan 126.1-79): it does not clear an explicit ACE on the parent's
  OTHER children (for example `profiles` or `nono-poc-root.pem`); each of those is judged by its own rule
  (the profile object has its own remedy, section 5), and the profile-object remedy printed for a failing
  profile FILE is the directory's, which is not proven to clear an explicit ACE on the file itself
  (deferred).
- A broad ancestor ABOVE the sink's parent is not changed by the block; the BroadGrant hint says so and
  tells the operator to restore its stock ACL first (section 5).

### 6.5 Popeye wire format (A1)

POPEYE v0.4.1 section 2.1 leaves the interface to popeye. The adapter in `mod wire`
(`crates/nono-proxy/src/agent_key.rs`) is nono's assumption: POST to the base URL plus the
path constant `MINT_PATH` (`agent_key.rs`) with `Authorization: Bearer <user key>` and JSON body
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
ProgramData root (`validate_and_join_sink_base`, `crates/nono-cli/src/receipt_sink.rs`).
Files `<sid>.receipt.json`, `<sid>.agent.json`, `<sid>.end.json`. Every object has a PROTECTED DACL
built from scratch: SYSTEM and Administrators full control, the supervisor user read, plus
create/delete-child/traverse on the directory only (6.2), `OW` read on every file and, once sealed, on
the directory. The directory DACL is applied at creation (section 1 step 2). The child gets read only
on `.receipt.json` and `.agent.json` (granted to `ExecConfig.package_sid` and `ExecConfig.session_sid`
when present) and traverse, read-attributes and synchronize on the directory (`DIR_CHILD_TRAVERSE`,
`agent_session_files.rs`; `grant_child_read`). `.end.json` has no child ACE and is not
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
`liveness_samples_after_main_exit>=1` (the grandchild outlived the main child; section 1; the field was
called `heartbeats_after_main_exit` before plan 126.1-69), and the script requires both. Since plan
126.1-70 the script compared a deep read-only snapshot of the real sink, not only the top-level entry
count. **Since plan 126.1-86 (R6-C-WR-04/05/06, R6-C-IN-06/08)** the check is `real_nono_untouched` over
the WHOLE `C:\ProgramData\nono` (profiles included), through the shared library
`scripts/lib/uat-126.1-common.ps1` (`Get-SinkSnapshot` / `Compare-SinkSnapshot`), which records per entry
its attributes, every data stream (name and SHA-256, so an alternate data stream is seen), the hard-link
count, owner + group + DACL + mandatory label, the SACL where readable, and the reparse tag, buffer and
target, all through read-only no-follow handles; an entry the user cannot read is listed and a change in
the unreadable set fails the comparison. It is self-tested non-elevated by
`scripts/uat-126.1-common-selftest.ps1` (33 rows at plan 86, 46 since plan 93, section 6.4; each
DIFFERENT row also asserting WHICH field differed). The round-5 and round-6 harnesses, whose snapshot missed those classes
(`scripts/uat-126.1-r5-sink.ps1 -SelfTest` was its self-test), are RETIRED stubs (exit 3, pointing at
`scripts/uat-126.1-r7-sink.ps1`). Measured read-only, non-elevated: the real tree had 682 entries (plan
87; 679 at plan 86, the difference being the gate binaries' writes), 0 unreadable, the SACL
`unreadable(privilege)` on every entry. The operator run for REQ-END-25 is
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
| Console Ctrl-handler revoke | Never fired by a real console event. It is covered by unit tests that call the handler body (`ctrl_event_body`) over a private slot: `agent_end_record_handler_path_uses_registered_ctx`, `agent_hold_job_console_path_quiet`, `agent_hold_job_close_event_bounds`, `agent_hold_job_close_event_drain_uses_close_bound`, and since plan 126.1-84 `close_handler_bounded_when_main_holds_lock`, `main_revoke_shortened_after_close`, `stale_retry_no_sleep_after_close`, `close_event_stale_retry_within_budget`, `guard_quiet_paths_unchanged`. Bounds and residuals are in section 1: both lock orders counted at compile time (HANDLER-FIRST 4000 ms and MAIN-FIRST 3560 ms, each plus 500 ms slack, under the 5000 ms OS deadline); the handler gives up on `run_lock` 4.5 s after the event without revoking; the four brief plain lock waits (registration slot, `ctx.target`, `ctx.refusal_emitter`, `ctx.refused_projection`); the emitter's and `.end.json`'s I/O are covered only by the slack (T-126.1-321, accepted; the key TTL is the backstop); an abandoned revoke worker is recorded as `key_revoked: false`. |
| Bad `key_id` refusal | Unit level only (`agent_refusal_key_id_uppercase`, `agent_refusal_key_id_short`); the stub cannot script it end to end. |
| Supervisor hard kill | Leaves TTL expiry as the only revoke; no `.end.json`. It also drops the record hold, so only the job-object kill of the child remains between a still-running child and a delete or rename of its records (6.2); every handle closes with the supervisor, so kill-on-close does fire. The job-drain rule (section 1) covers every path that runs code; a hard kill runs none. On a legacy sink the DENY ACE for the session SID is not revoked and stays, naming a SID that no longer exists (a hardened sink never gets one), and the chain-file hold closes with the supervisor, so a child still alive can delete its own chain file on a legacy sink until kill-on-close ends it. |
| Record hold, sink guard and chain-file hold leaked after a drain timeout | If the job has not emptied after 5 s the record hold, the receipt sink guard (on a legacy sink, the session DENY ACE) and the chain-file hold stay in place until the supervisor exits (all `mem::forget`-leaked together), and the revoke context keeps a duplicate job handle (section 1). The next session is unaffected (new session directory, new SID, new chain file). |
| Panic revoke is best effort | The hook does not wait on a lock and takes no tracing writer lock on any thread it involves; its only waits are the job drain, bounded at 2 s, and the revoke worker, bounded at the 4 s revoke timeout plus 0.5 s (6.5 s in all, even with a stuck worker; an abandoned worker is recorded as `key_revoked: false`). A double panic, a stack overflow, a direct abort, or a panic while the registration slot or revoke serializer is held leaves only TTL expiry. A panic before any receipt exists leaves `.end.json` but no chained `Refused` record (the hook skips the post-mint emitter). The console handler, unlike the hook, waits on the revoke serializer: on a close event for at most 4.5 s after the event (then it returns without revoking), within the counted close-path bounds. **Withdrawn (R6-C-WR-01):** "at most the 4 s revoke timeout, which can exceed a close event's 5 s OS deadline". Section 1. |
| Chain write failure on a refusal path | If no `Ran` record exists, no receipt of any kind is written (no projection, no chained record), only `.end.json` if that succeeds. If the corrective post-spawn `Refused` chain write fails after the gate chained `Ran` (plan 126.1-41), no `.receipt.json` and no `.agent.json` remain, the chain's last record stays the false `Ran` record, and the guard's fallback chains a `Refused` record with the real `pid` (null handles, every live row `Unconfirmed`) only if the sink works again at finish; a sink that stays down leaves the `Ran` record last (section 1, section 4). |
| Forward-HTTP audit paths | The structured audit event store still records the inbound request path (phantom-redacted, query redacted) for forward HTTP to non-injected hosts (`log_l7_request`) and for non-session routes. Session audit events are path-free only for agent session routes (A-WR-07). |
| Request head bounds (replaces "Unbounded request line", plan 126.1-31; truncated heads, plan 126.1-39) | Fixed: every head line is read through a byte cap (request line 8 KiB then 414; header block 64 KiB or one LF-less line then 431; non-UTF-8 bytes then 400), the request line passes one strict parser on every path, and a head that ends before the blank line is refused with 400 (section 3 (e)). No head-related residual remains except the unzeroized `BufReader` buffer (T-126.1-173, below). |
| Forward path: Upgrade/WebSocket removed (plan 126.1-33) | Forward HTTP strips hop-by-hop headers (including `Upgrade`) and sends `Connection: close`, so an upgraded protocol over the forward path no longer works; an origin silent for 30 s, a relay longer than 300 s, or an upstream that does not read the request within that deadline (plan 126.1-37) is cut (section 3). |
| User-key value check is a whole-value compare (plan 126.1-28) | A child variable embedding the key in a larger string, and an OAuth2 client secret, SPIFFE or AWS credential equal to the user key at the proxy, are not caught by the digest; they are covered only by the reference walk (section 2). |
| Credential copies that remain (plans 126.1-32, -39, -40, -48, -49, -50, -63; T-126.1-144, T-126.1-173, T-126.1-212) | The complete list of section 3 (e) (12 items): `KeyMaterial::duplicate_for_route` (exact-size zeroizing, one per route); `parse_mint` (serde_json's scratch buffer on a key with JSON escapes, hyper's un-zeroized response `Bytes`); the same serde_json escape scratch buffer when a captured OAuth response or an OAuth2 token response is parsed (T-126.1-212; since plan 126.1-63 the only copy left on that parse: the value dropped on a parse error and the backstop's key copies are gone); copies inside `url`, hyper, tokio and tokio-rustls/rustls (T-126.1-144); the JWT-SVID inside the `spiffe_workload` crate's own value; the exact-size `Zeroizing` clones returned by `get_or_refresh`; the exact-size `Zeroizing` copy returned by `CapturePhantomStore::resolve`; the re-serialised forwarded capture response (phantoms only); `urlencoding::decode_binary`'s own `Vec` (moved into `Zeroizing`); the tokio `BufReader` internal buffer (`Proxy-Authorization` bytes, the child's own session token); the proxy session token in plain `String`s; and the fact that a scanner cannot prove absence of copies (the behavioural capacity, pointer and differential tests are primary). |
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
| Test-only feature in release builds | CI and every release build assert that `nono-sandbox-proxy`'s `test-support` feature is absent from the dependency graph of EVERY package the release job builds, `nono-sandbox-cli` and `nono-shell-broker` (R4-A-IN-06, plan 126.1-53), for `--target all` and `x86_64-pc-windows-msvc` and for the default and every non-test feature set: for the CLI the proxy must be present and carry no `test-support`; for the broker the proxy may be absent, the broker's own graph must be non-empty, and no proxy line may carry `test-support`. One script, `scripts/check-release-graph.sh`, run from the step "Assert release graph excludes proxy test-support" in `ci.yml` and from the `release-graph-guard` job that `build` needs in `release.yml` (section 3). Validated locally only; not yet run on CI runners. |
| Broker-spawn reachability for a WriteRestricted child (plan 126.1-42, T-126.1-184 accepted) | Unmeasured: whether a `WriteRestricted` child can ask a broker service (COM activation, WMI, Task Scheduler) to start a process. A process started that way is created by the service, not by the child, so it is not a member of the job: the job drain neither waits for it nor ends it, and the record hold can be released while it is alive. Its token, and therefore its access to the record files (6.2 argues from the child's restricted token), were not measured. Needs a live probe before the claim "the records are protected from everything the child can start" can be made. |
| Reverse-route bound sizing (plan 126.1-38, T-126.1-168 accepted) | Upstream idle 300 s and overall exchange 3600 s (and, on a session route, the agent key's remaining TTL, with whole-second granularity) were chosen for LLM and SSE streams and were not measured against the real services. A stream that pauses longer than 300 s or runs longer than an hour is cut, with the status seen so far audited (section 3). |
| Revoke-context job-handle duplicate (plan 126.1-41, R3-B-IN-02) | Kept deliberately for the life of the revoke context: the console handler and panic hook read it lock-free. As a consequence closing the containment's handle is not the last close of the job object and `KILL_ON_JOB_CLOSE` is a backstop only for hard kills and non-agent sessions; the explicit terminate is the guarantee (section 1). |
| Proxy cancellation latency (plan 126.1-37) | Shutdown cancels a connection task at the next poll of its future; a task blocked in a non-async call would not be preempted. None is known on these paths (section 3). |
| Template-rule side effects (plan 126.1-36) | A literal `%NAME%` anywhere in an agent profile is refused; the capability banner of a non-agent profile still shows the expanded path of a granted environment-sourced path; CLI-flag paths are not shielded (6.4). |
| Legacy receipt sink: a non-agent session's child can delete OTHER sessions' closed chain files (plans 126.1-46, -47, -52; operator decision 2026-10-25; 53 #3, split by plan 126.1-88) | **For the Low-IL arms: RESOLVED.** `BrokerLaunch` and `LowIlPrimary` are refused on every sink that is not Hardened (W6, plan 126.1-76), so their child never runs beside a Legacy sink; and under the Medium `NO_WRITE_UP` guard such a child was measured unable to create, rename OR delete an unheld segment on `legacy_real` (plan 74, `test_delete_denied=true`, the hold probe's `guard` row `foreign_delete_succeeded=false`). **For the `WriteRestricted` arm: stays, as measured.** On `legacy_real` the `WriteRestricted` child deletes chain files because the user holds FILE_DELETE_CHILD on a user-owned legacy sink and the restricted pass does not check DELETE or FILE_DELETE_CHILD; no DENY ACE on the session SID can stop it (measured, plan 47), and the Medium label does not apply to a Medium-IL child. Each session's OWN live CLI segment is held without FILE_SHARE_DELETE from the gate until the job is EMPTY, for non-agent sessions too since plan 126.1-67 (`ChainFileHold`, `release_session_guards`; measured `own_delete_denied=true`, and on a real launch `own_chain_survived=true`), but other sessions' segments that are no longer held stay deletable by that child (operator decision "legacy non-agent delete of closed files" kept). On the UNGUARDED Legacy shapes of plan 75 (`ForeignOwner`, `UntrustedAncestor`) the WriteRestricted and AppContainer children were measured denied the delete of a chain file; there the owner of the sink or of the failing ancestor can rename or delete records. Migrating the sink with the setup block (section 6.4 "Receipt sink") closes this. Agent sessions are not affected: they refuse a legacy sink. A hard kill of the supervisor releases the hold; a launch with no session id, or a non-agent launch whose gate wrote no chain record, has no hold (silently, since plan 126.1-76). |
| Pre-migration chain records keep their creation ACL (plan 126.1-45) | The setup block freezes existing records (inherited ACEs copied to explicit) and never moves, rewrites or deletes them, so their effective access is unchanged. A record written before plan 126.1-45 on a user-owned legacy sink gave the writing user full control, including DELETE, so a same-user `WriteRestricted` child may still delete it after the migration. Records written since plan 126.1-45 are protected. |
| Operator-side migration of this host's real sink | **RESOLVED on 2026-10-26 by the operator (`ae3aca3b`).** The operator ran the then 12-line setup block on `C:\ProgramData\nono\receipts` from an elevated PowerShell; read-only `sink_acl_shape_live_readonly` then printed `real_sink_verdict=Hardened(None)` (before: `Legacy(Descriptor)`), and plans 74 to 87 re-read it Hardened (`icacls`: `BUILTIN\Users:(RX,WD,AD)`, `BUILTIN\Administrators:(OI)(CI)(F)`, `NT AUTHORITY\SYSTEM:(OI)(CI)(F)`, `Mandatory Label\Medium Mandatory Level:(NW)`). Agent sessions on this host are no longer refused for the sink. Residual: a handle opened before the migration keeps its old rights until it closes (`126.1-UAT.md` "Operator action 2026-10-26": restart `nono-agentd`, which was running, for a clean state). The 13-line block of plan 126.1-79 adds the parent `/reset`; the pre-check of that run found no explicit foreign ACE on the real parent (its CREATOR OWNER ACE is inherit-only, which the Ancestor rule skips), so the real sink did not need it. **Withdrawn as false (plan 126.1-98, deferred item 39):** the plan-88 sentence "No test or UAT writes under `C:\ProgramData\nono`". The gate's NON-ignored test binaries do write there: the plan-89 gate added 18 top-level `receipts\<sid>.jsonl` chain files and 1 session directory with its `DirectCli` `Refused` projection (the control run of `agent_cli_dry_run_exits_zero_and_never_loads_the_user_key`), measured by a read-only deep snapshot before and after (685 then 705 entries). **Restated:** no UAT step and no ignored live helper writes under `C:\ProgramData\nono` by design (plans 92 and 96: the live helpers refuse the real nono, and the r7 harness's spanning row FAILs on any change from its prepare pin; plan 99's operator run is the live check). The non-ignored test suite writes new entries only, a documented footprint (`resolve_sink_dir` refuses relocation in a non-test build); the real sink's own owner, group, DACL, label, attributes and streams, the root's SDDL, and every existing entry stayed unchanged in that measurement (deferred item 39), and plan 99's snapshot re-measures it. A change to the real tree's descriptors or to any existing entry is a FAIL, not a footprint. |
| Squatting and planting segments in a hardened sink (plans 126.1-46, 126.1-62; rewritten for R5-B-WR-03) | **Withdrawn:** the plan-53 row "if they learn the unpredictable session id ... Denial of service only, not tampering". Session ids are LISTABLE by every local user (Users hold `FILE_LIST_DIRECTORY` on the sink), and by design another local user may CREATE there (Users hold FILE_ADD_FILE). What remains: (1) **planting is detected:** a planted `<sid>.broker.jsonl` or any other segment of another account fails `nono receipt verify` as `FAILED (foreign: ...)`, `FAILED (foreign writer)` or `FAILED (not produced by this session's launch)` (section 4), so another user can no longer add verified records to a victim's session; (2) **denial of service remains:** another user can pre-create `<victim>.jsonl` or `<victim>.broker.jsonl` as soon as they see the victim's id, the victim's writer then refuses the foreign owner/DACL and degrades visibly (D-04), refuses (agent session), or the broker degrades; and the victim's verify then fails; (3) a WHOLE session planted by another account under an unused id verifies as protected with that account's writer SID, which verify prints (provenance is not identity outside the sink). |
| Retained handles on a sink not created by an administrator (plans 126.1-54, -55; R5-B-CR-01 fix 2 residual) | Premise 3 is measured: a handle opened with WRITE_DAC before a lock-down DACL keeps WRITE_DAC after it (`retained_handle_reacl_succeeded=true`), and no DACL change, `takeown` or `/reset` revokes it. So a process that opened the sink, its parent or a record with WRITE_DAC, WRITE_OWNER or DELETE BEFORE the sink reached the hardened shape can still re-ACL or delete through that handle. The setup block's note says so; for a sink an administrator did not create, the operator may replace it with a fresh one instead (6.4). Not detectable from the descriptor. |
| Same-user retained handles on a current-user-capped sink (plan 126.1-55, T-126.1-239; plan-checker info 10) | A sink capped by OWNER RIGHTS and owned by the CURRENT user is Hardened for that user even if one of that user's own processes kept a WRITE_DAC handle from before the cap. The owner rule is deliberately wider than review fix 2 ("owner == current user only for a sink this process has just created"): only same-user processes that ran BEFORE the cap can hold such a handle, the user is trusted by definition, and the sandboxed child's token cannot open WRITE_DAC there. Another user's capped sink is Legacy(ForeignOwner). |
| Admin-side TOCTOU in the setup block (plan 126.1-58, T-126.1-252) | The two link checks (`throw` on a reparse point) run before the `takeown`/`icacls` lines. A user who can rename or replace the parent or the sink between the check and the re-ACL (for example under a user-owned `C:\ProgramData\nono`) gets the elevated commands applied to a link's target. A `throw` also stops only its own pasted line; the first note tells the operator to run none of the remaining lines after an error. Mitigation: paste on a quiet host, and read the `skipped link (not frozen)` lines. |
| Low-IL broker arm (PTY, `BrokerLaunch`) on a Legacy sink (plans 126.1-61, deferred 53 #3; RESOLVED by plans 126.1-74 and 126.1-76) | **Withdrawn (R6-B-CR-01):** "The PTY broker arm is NOT refused on a Legacy sink". Since plan 126.1-76 (W6) both Low-IL arms are refused on any sink that is not Hardened, in the CLI (Gate stage, before resume) and in the broker (decision before the `Ran` write; a `Refused` broker record, never `Ran`). The pre-round-7 measurement stays as history: under the phase-118 Low label (mask 0x6, no NO_WRITE_UP) the Low-IL child created files, and without the segment hold deleted and renamed its own live broker segment (`own_rename_denied=false own_delete_denied=false`); it deleted another session's CLOSED broker segment (`foreign_delete_succeeded_control=true`). Under the Medium `NO_WRITE_UP` guard of plan 74 the same child is denied create, rename and delete (measured), and verify FAILS any Low-labelled segment (plan 78, end to end). |
| Non-agent drain before releasing the chain hold (plan 126.1-67) | Teardown cost measured: median 34 µs to release a containment holding a chain file on an empty job (30 µs before), whole `cmd /s /c exit 0` launch median 137.1 ms (134.7 ms before). Worst case `JOB_DRAIN_BOUND` = 5 s, only when a job process does not die after `TerminateJobObject`; then the holds leak until supervisor exit with `JOB_DRAIN_TIMEOUT_WARNING`. Non-agent runs that wrote a chain record now terminate surviving descendants when the main child exits. |
| Job-handle and chain-hold close order at process death during a console close (plan 126.1-67) | If the OS ends the supervisor during a close event, every handle closes with it, and the order in which the OS closes the job handle and the chain-hold handle is not defined, so a job process that has not yet died is not ordered against the hold release. For agent sessions the close handler has already terminated and drained the job (0.5 s bound) by then; non-agent sessions install no close handler. |
| Hold identity is shape plus session tail, not a file index (plan 126.1-67; plan 126.1-77) | The held CLI segment must be the protected chain-file shape for the current user and its last record must name the session; since plan 126.1-77 the broker checks the tail too, every chain-file open is no-follow, and resume is session-bound in both mirrors. A file-index compare was not used (`MetadataExt::file_index` is unstable on Rust 1.82). A same-user UNSANDBOXED process that deletes the gate's file and recreates a protected-shape file with a matching tail is out of the threat model. **Corrected (R6-B-CR-01, 71 #16's premise):** the earlier reason "the sandboxed child cannot create in the sink (`sink_create_denied=true`)" was measured for the `WriteRestricted` child only; the PTY arm's Low-IL child could create under the old Low label. The premise now rests on: Low-IL arms refused beside a non-Hardened sink (W6); the Medium `NO_WRITE_UP` guard (Low-IL create measured denied, plan 74); WriteRestricted and AppContainer create measured denied on the guarded and unguarded Legacy shapes (plans 46, 75); and verify failing a Low-labelled segment (plan 78). Follow-up: a file-ID compare once `file_index` is stable. |
| Long-form paths (plans 126.1-54, -57) | The ancestor walk fails closed on an 8.3 component. Every sink path is converted with `GetLongPathNameW` (`nono::long_path_name`) before the walk, and the base is the known folder in long form, so an 8.3 `%PROGRAMDATA%` or `%TEMP%` no longer fails the verdict; a path that cannot be converted (missing, unreadable) is `Err`. Not yet observed on a real 8.3 CI runner. |
| Expected-broker-segment rule (plan 126.1-62; operator default) | A session whose LAST primary record is `Ran` with a broker arm and that has no broker segment FAILS verify (`MISSING (expected for token arm ...)`). Measured read-only on this host's real sink: 25 historical sessions fail this way (compatibility notes). Kept fail-closed. |
| Shared `unknown-session.broker.jsonl` (T-126.1-202, accepted; R7-B-IN-03 DEFERRED by plan 126.1-98) | The broker writes to this shared segment only when `NONO_SESSION_ID` is empty or not filename-safe (`BrokerReceiptWriter`, `crates/nono-shell-broker/src/main.rs`), and each record carries the RAW id, while the resume (`broker_resume_point`), the hold and verify compare against the raw id. Every path fails closed: a second such session with a different raw id is refused on resume ("does not name this session"), so D-04 degrades and no broker receipt is written; `nono receipt verify unknown-session` FAILS (`FAILED (foreign record: a record names another session)`, section 5); and the real session's primary then reports `MISSING (expected for token arm ...)`. With per-file DACLs a second user's broker also refuses to resume the first user's segment. The input is CLI-controlled, and the finding is in a different crate and class from every round-8 fix. Follow-up: write NO broker receipt for an id that is not filename-safe (warn, D-04) instead of sharing a fallback segment (`deferred-items.md` "From plan 126.1-98"). Safe session ids are the normal case. |
| `nono-agentd` tenant chain files on a legacy sink | Not covered and not measured. Daemon tenants are not agent sessions (D-14 refusal in `handle_launch`); the daemon binary has no chain-file hold and keeps the legacy-tolerant `ensure_sink_guarded`; its child is an AppContainer, whose delete reach on a legacy sink was not probed. |
| Stale projection held open past finish (plan 126.1-52, T-126.1-224 accepted) | If a third party (AV/EDR scanner, same-user reader) holds `.receipt.json` past the bounded retries at reconcile and at finish, the stale `Ran` projection stays on disk. It fails the projection-validity rule (its hash is not the last chain record's `leaf_hash`), two fixed `nono_security` warnings mark it, and `.end.json` is written (section 4). |
| Early upstream response on a failed write is discarded (plan 126.1-51, T-126.1-222 accepted) | When the upstream request write fails or times out, any response the upstream already sent is not read or relayed: the client gets a 502 and the one `UpstreamConnectFailed` denial is audited (section 3 (e), section 5). |
| DNS resolution and per-address connects are outside the exchange bound (R4-A-IN-05, deferred) | `check_host`'s `lookup_host` has no timeout and `connect_to_resolved` tries each address with 30 s, so a request can be held for N x 30 s plus resolver time before the exchange deadline starts. The session deadline is re-checked before injection, so key safety holds; shutdown cancels the task. A single wrap would move the steps whose order `reverse_handlers_rate_limit_after_gate_before_check_host` pins and would also bound the body read (section 3 (e), `deferred-items.md`). |
| Non-quiet `revoke_blocking` drops its runtime normally (plan 126.1-51) | Only the quiet path (`revoke_blocking_quiet`, console handler and panic hook) returns at its cap with `shutdown_background`; the normal `finish` path's `revoke_blocking` can wait for a stuck blocking-pool resolver task when its runtime drops. It is not on a console-close path. A detached quiet resolver thread may still complete later (`key_revoked: false` stays the conservative record). |
| No-copy scanner limits (plans 126.1-48 to -50) | The interprocedural scanner does not follow closures, trait-object or generic dispatch, turbofish calls, `for` or `match`-arm bindings, struct fields or non-view method results; macros are text; capture bytes are terms only through their declared types; propagation is narrowed to credential-valued terms (operator-accepted). It is a secondary guard (section 3 (e)). |
| Sink hint paste caveat (plan 126.1-45) | **Resolved by plan 126.1-58 (withdrawn as a residual).** Every printed block ends on the prose terminator line, so the ` (HRESULT: 0x<code>)` suffix and the `RequireReceipts` wrapping land on prose, never on a command; 30 rendered forms parse in PowerShell 5.1 with no `HRESULT` on any command line (section 5; `deferred-items.md` 53 #10 RESOLVED). |
| Decisions taken unattended in round 6 (operator said "run unattended", 2026-10-25) | (1) **Broad-grant refusal ON**: a Legacy sink that any broad principal can re-ACL, re-own, rename or delete is refused for every session, because records written there could be removed by any local user and would look authoritative. (2) **Owner rule = current user only**: a capped sink is Hardened only for the user who owns it, because a foreign owner's retained handle cannot be ruled out from the descriptor. (3) **Verify FAILS a missing expected broker segment**, expected only when the LAST primary record is a `Ran` broker arm, because the broker segment writer has existed since 2026-08-16 (`70ebe6ee`), so a missing segment means a writer bug or a deletion, not "never produced". (4) **Pre-plan-45 segments get the LEGACY verdict** (pass, provenance limited to the owner), because failing all history would make verify useless on every upgraded host, while their unprotected DACL makes a stronger claim false. (5) **The test gate's writes to the real sink are a recorded footprint**: the gate's integration binaries write receipts to `C:\ProgramData\nono\receipts` by design (`resolve_sink_dir` refuses relocation in a non-test build), and each round records the before and after snapshot (`deferred-items.md` "From plan 126.1-71"). |
| Hard links to chain files (T-126.1-305, accepted; plans 126.1-77, -78, -79) | A hard link is not a reparse point: the no-follow chain-file opens and verify do not refuse it, and verify does not count links. Creating one to a protected chain file needs `FILE_WRITE_ATTRIBUTES` on the target, which the chain-file DACL (`0x0012008D` for the user, OWNER RIGHTS read) grants to no non-trusted principal; on a pre-plan-45 legacy record the owner's full control does grant it. Not probed live. The setup block's freeze now covers hard-linked records (plan 79, measured `hard_link_frozen=true`); since plan 126.1-90 (R7-B-IN-02) its note states that freezing one also freezes the same file under its other names, wherever they are, so an unprivileged planter on a pre-hardening sink can choose a file the elevated freeze converts (no effective-access change at that moment; section 6.4). Deferred 71 #20 is RESOLVED except this item. |
| Broker segment hold ends at the broker's DIRECT child (R5-B-WR-02 PARTIAL; W3) | The broker releases its segment hold when its direct child's wait returns; that child's descendants keep running in the job until the CLI drains it. Since W6 a Low-IL broker child runs only beside a Hardened sink. Measured on `legacy_real` under the Medium `NO_WRITE_UP` guard (plan 74, hold probe `guard` row): a Low-IL child could not delete even an UNHELD segment (`foreign_delete_succeeded=false`), so on a sink where descendants can run they can at most delete a closed segment where the label does not apply, and verify then FAILS the session's missing expected broker segment (`MISSING (expected for token arm ...)`). Follow-up: hold the broker segment until the job is empty, if ever needed. |
| An unguarded Legacy sink (plan 126.1-75, the measured W13 decision) | On `Legacy(ForeignOwner)` and `Legacy(UntrustedAncestor)` sinks whose labels pass, non-agent receipts are written with no guard write. Every confined WriteRestricted and AppContainer attempt was measured denied there (plan 75). What remains: whoever owns the sink, or controls the failing ancestor, can rename or delete those records (the owner-rename control succeeded), which the LegacyUnguarded hint states. The ForeignOwner write on a real foreign-owned sink and the fresh-host ProgramData write are proven by the sixth UAT run (2026-10-27) (rows (d) and (e): `Legacy(ForeignOwner)` and `Legacy(UntrustedAncestor(...))`, each `guard=Ok receipt_written=true descriptor_unchanged=true unguarded_hint_seen=true`); row (d) runs no confined child. |
| A single other user owning an UNCAPPED Legacy sink (R6-B-IN-02, second half) | Not refused, only warned (`Legacy(Descriptor)`, guarded): that one user can re-ACL and delete every user's records there. Not a broad principal, so the broad rule does not cover it; nono never prints such an owner. Follow-up: optionally refuse a non-current-user uncapped owner for other users' sessions. |
| `create_dir_all` through a link ABOVE the parent (plan 126.1-74) | The parent is held no-follow and final-path checked before the sink is created, so no sink is created through a link; but `create_dir_all` can still create a missing PARENT through a junction above it before the check refuses. A victim-created empty directory in an attacker-chosen place remains possible; no record is written there. |
| Ordering operators between digests (T-126.1-314, accepted; plan 126.1-81) | The two constant-time guards forbid 16 spellings (both lists equal on every platform, `compare_forms_parity`), but not `<`, `>`, `<=` or `>=`, which cannot be told apart lexically from the scanned bodies' legitimate comparisons. The behaviour tests are primary. |
| Payload-scan class limits (plans 126.1-83, -95) | `Display` / `.to_string()` / `format!("{value}")` on a `Value`, a type-inferred `parse()`, renaming aliases (`use serde_json as sj;`) and non-serde mechanisms are outside the lexical scan (section 3 (e)); behaviour tests and code reading carry them. Since plan 126.1-95 multi-line `use` groups, globs, spaced spellings, deep paths and the UFCS `FromStr` forms ARE in the scan (section 3 (e)). |
| `#[cfg(test)]` classifier limits (plans 126.1-82, -83, -95, -97) | The CLI classifier does not handle a multi-line attribute whose last line also carries the item (rustfmt never produces it); the proxy scanners close a gated STATEMENT at `;` or `,` (an item at `;` only since plan 95), so a gated multi-line statement whose first line balances without `;` leaks its continuation into production text (the safe direction); the line lexers carry no string state through a block comment (`/* " */`); the CLI scanner carries no string state across a trailing `\` continuation, so `production_code_of_any` panics on a `/*` inside a continued string literal (deferred item 42; the single-owner scan reads those three files raw, `RAW_SCANNED`). The line-anchored cuts of 71 #19 are unchanged. A future live `#[cfg(test)]` block written with its body at the item's own indent fails the CLI sibling rule loudly, by design (plan 95). The proxy case-table tests and `compare_forms_parity` read sibling-directory files and FAIL loudly in a packaged proxy crate, by design. |
| Time-arithmetic spelling guard limits (plan 126.1-81) | `time_arithmetic_checked_structurally` follows only `let` bindings initialised directly from `Instant::now()`; a helper returning an `Instant`, a struct field or a parameter followed by `+` is outside it. The behaviour tests are primary. |
| Exchange-record cancel windows outside the `AuditOnDrop` class (plan 126.1-80; narrowed by plan 126.1-91, R7-A-WR-01) | **Closed by plan 126.1-91:** a cancellation during the forward upstream request write, inside `write_upstream_or_deny`, and during the capture relay's buffered upstream read now records the exchange exactly once (the guard is built before the first upstream write; section 3 (e)). **Remaining:** (1) the external path while draining the enterprise proxy's response headers, before its `log_allowed` (unchanged by plan 91); (2) the token-endpoint contacts that precede an exchange, `managed_auth.acquire` (the OAuth2 client-credentials fetch in `handle_reverse_proxy`'s credential step) and `spiffe_assertion.cache.get_or_refresh()` (in `handle_spiffe_assertion_credential`), are not exchange records, so a cancelled token acquisition is not recorded as an exchange (plan 91 scope statement; declared out of class). Follow-up for (2): decide whether the acquisition itself needs its own audit event. Also stated: a SPIFFE-route capture exchange cancelled during the buffered read records the site's `log_l7_request` (status 502, with `spiffe_context`), not `log_allowed`; a non-SPIFFE capture exchange records `log_allowed` with no `capture_context`; each is exactly one record. The discovery test scans four files and does not follow an aliased import. |
| Close-path emitter and `.end.json` I/O (T-126.1-321, accepted; plan 126.1-84) | The only close-path steps with no bound of their own; the 500 ms slack in both counted lock orders is for them. If they overrun it, the handler returns at 4.5 s without revoking and the process ends mid-write; the key TTL is the backstop. |
| Retained handles from before the real-sink migration | As `126.1-UAT.md` states for the operator's 2026-10-26 migration: a handle opened on the real sink or a record before the migration keeps its old rights until it closes (premise 3); restart long-lived processes (`nono-agentd`) for a clean state. |
| The `nono_security` Legacy warning text on an unguarded sink (plan 126.1-75 deviation 3) | It still reads "applying the phase-118 guard" where the guard makes no write; the LegacyUnguarded warning beside it says what happens. The text is code (`LEGACY_SINK_WARNING`, broker mirror), deferred. |
| Decisions taken in round 7 (plans 126.1-72 to 126.1-87) | (1) **W6 (operator):** the Low-IL arms run only beside a Hardened sink, fail-closed, whatever `RequireReceipts` says; the broker decides from its held verdict before the `Ran` write and writes `Refused`, never `Ran`; no corrective record for a Gate-stage refusal of a non-agent session. (2) **The Medium `NO_WRITE_UP` label is kept as depth** on Legacy sinks for the arms that still run there. (3) **W13 (measured):** the unguarded write on `ForeignOwner`/`UntrustedAncestor` sinks was KEPT, not narrowed, because every WriteRestricted and AppContainer attempt was denied. (4) **The stricter label rule:** no inherit-only or inheritable exemption. (5) **One shared case table** for the three `#[cfg(test)]` classifiers instead of one shared lexer (the CLI and proxy are separate crates; the table is data both can read). (6) **The drop-guard design** (`AuditOnDrop`, Drop the single emit point) where the status is known only at the first chunk, record-first elsewhere. (7) **The frozen-legacy shape** is recognised narrowly as legacy (orchestrator addendum to plan 78). (8) **The r5 and r6 UAT harnesses are retired** (exit 3) in favour of the shared library and `scripts/uat-126.1-r7-sink.ps1`. |
| Decisions taken in round 8 (plans 126.1-90 to 126.1-97) | (1) **A verified session on a Legacy sink exits 2** (`ActionRequired`), not 0 and not 1, so a consumer that tests the exit code cannot mistake it for a Hardened pass and a failure stays distinct; an unclassified sink exits 1 with no segment read. A `--allow-legacy-sink` flag was rejected (plan 90). (2) **The verify verdict is account-independent** (reference `None`; the orchestrator's more restrictive option after plan check 1): a user-owned sink is never Hardened for any verifier, because the owner may hold a pre-cap WRITE_DAC handle (plan 54 premise 3) and owner == writer is exactly that case. (3) **The r7 harness is amended in place**, not replaced by an r8 file (plan 96, planner decision), so the operator keeps one live harness. (4) **The spanning real-tree compare is strict**, and nono-agentd's presence at prepare is recorded in the row rather than excused, so any real-sink writer between prepare and cleanup FAILs the row (plan 96). (5) **`Directory.Delete` over `cmd rd`** in the link-safe delete line, because the path validator `Test-UatMetachar` refuses only `'`, `;`, backtick, `$`, CR and LF, so under `cmd /c` the characters `&`, `|`, `%`, `^` and `"` would be live; with a pre-unlink walk because `Directory.Delete(p, true)` alone fails non-elevated on a nested junction (plan 93). (6) **The exchange guard is built before the first upstream write and denials disarm it**, one guard per reverse site (plan 91). (7) **An enum is never a leaf** in the agent-profile destructure (plan 97). (8) **The single-owner scan reads the whole crate**, with unscannable files read raw (`RAW_SCANNED`, fail-closed) rather than skipped (plan 97). (9) **Exit codes are documented in an `after_help` block** shown by `-h` and `--help` (plan 97). |
| Time-of-check premise of the unguarded write (R7-B-IN-01; plan 126.1-90) | On a `Legacy(ForeignOwner)` sink the premise that the leaf denies every confined child holds when nono reads the descriptor; the owner can add an allow ACE afterwards, and `Unguarded` writes no per-session DENY ACE to override it (section 1; stated in the LegacyUnguarded hint). No end-to-end plant was confirmed. Follow-up (deferred, optional): re-read the sink DACL after the receipt is written and warn if it changed. |
| Creator of an auto-created sink now sees `legacy-sink` (plan 126.1-90) | A sink the writer created itself is owned by the creating user, so `nono receipt verify` reports it `Legacy(ForeignOwner)` for every verifier, the creator included: its verified sessions exit 2 with `provenance: legacy-sink`, where they read `protected` and exited 0 before. The writer path is unchanged (agent sessions still run on it under a trusted parent). Remedy: the administrator-built form (section 6.4). |
| Same-user rewrite of the r7 state and the pinned snapshot (plan 126.1-96, T-126.1-358, accepted) | Both live in `%TEMP%`, so a same-user process can rewrite them together and `real_tree_untouched_since_prepare` would not see it; the row text says so. Mitigation: prepare prints the pinned hash (`Note this hash; verify and cleanup print it again.`) and the operator compares it across phases (plan 99). |
| UAT mechanisms not proven on this host (plans 126.1-92, -93, -96) | (1) **8.3 row:** on a host with short names disabled the r7 row (2a) is SKIPPED (a WARN) and the 8.3 spelling is not proven there; this host has short names, and `r5_root_decision_refuses_real_nono` refused `C:\PROGRA~3\nono`. (2) **Perturbation P-a of plan 93** (the round-7 recursive `Remove-Item`) did NOT make D1 or D1b RED on 5.1 or pwsh on this host (that `Remove-Item` did not traverse); the traversal proof is P-a2, a hand-written traversing delete, which made D1 and D1b RED on both shells. P-b went RED on the message only, because the walk's second reparse check still refused. (3) Elevated `DeleteVolumeMountPoint` behaviour was not measured (the unlink walk makes the line independent of it); elevated D rows stay an operator check. (4) The symlink half of D1b ran only under pwsh (5.1 cannot create a directory symlink non-elevated here, `symlink_privilege=false`). (5) The full self-test under pwsh was never run (the permission classifier denied it; `-Only D` ran on both shells), and `-SelfTestSpan` ran only under Windows PowerShell 5.1. (6) The real-tree pin, span and positive-control rows have no live run yet; plan 99 is their first. |

### Compatibility notes

**`malformed_request` audit category (R2-A-IN-03, deferred with reason).** Phase 126.1 added
`NetworkAuditDenialCategory::MalformedRequest` (`crates/nono/src/undo/types.rs`, wire string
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
templates in log lines; new launch refusals (section 5). Added by the round-4 gap closure (plans
126.1-45 to 126.1-52): an agent session is refused on a receipt sink that is not hardened (on a host
whose sink predates plan 126.1-45 this means every agent session until the elevated setup runs); chain
files are created with a protected DACL and a resume of a foreign-shaped segment is refused; every ACL
remedy is a multi-line block (reason line, notes, the header `Run from an ELEVATED PowerShell, one line
at a time:`, one command per line); a user key may not use a name in `TEMPLATE_ENV_NAMES`; an upstream
write failure or timeout on any proxy path is a 502 plus one `UpstreamConnectFailed` denial (the
forward write timeout is no longer an L7 "Succeeded / 502" record); a stale `.receipt.json` can remain
only when held past finish and is identified by the projection-validity rule (section 4).

**Added by the round-6 gap closure (plans 126.1-54 to 126.1-70), consumer-visible:**
- **`nono receipt verify` (Windows) checks provenance, writer consistency and expected segments.** It
  FAILS a session with an unexpected broker segment, a broker segment of another writer, mixed
  protected and legacy segments, or a foreign segment; and it FAILS a session whose LAST primary record
  is `Ran` with a broker arm (`BrokerLaunch`, `BrokerLaunchNoPty`) but that has no broker segment
  (`MISSING (expected for token arm <arm>)`). A broker that degraded under D-04 without writing its
  segment therefore now fails verification. **Measured read-only on the operator host's real sink**
  (plan 126.1-62): of 396 sessions, 371 verify (315 primary-only LEGACY, 39 LEGACY primary plus broker
  with the same owner, 17 protected, all written after plan 126.1-45) and **25 FAIL**: sessions of
  2026-09-05 to 2026-09-08 whose last record is `BrokerLaunchNoPty` `Ran` with no broker segment. The
  broker segment writer has existed since 2026-08-16 (`70ebe6ee`), so a missing segment means a writer
  bug or a deletion. The decision is to keep fail-closed; an operator who needs those sessions to pass
  must investigate them, not relax the rule.
- **Pre-plan-45 unprotected segments get the distinct verdict** `LEGACY (unprotected segment: chain
  checked, provenance limited to the owner)`; verify passes, and the JSON `provenance` is
  `legacy-unprotected`. Mixed provenance FAILS. Parse errors no longer carry serde's text.
- **Sink hints have four causes** (CreateFailed, DescriptorUnreadable, LegacyGuardFailed, BroadGrant),
  each printed block is the freeze-first setup block (12 lines at round 6, 8 under a system-directory
  parent; 13 and 9 since plan 126.1-79) and ends on the prose terminator line; a descriptor READ failure is reported as a read
  (`cannot hold and classify the sink`), never as "Failed to apply".
- **The `RequireReceipts` render line** for `EnforcementReceiptEmitter` replaces the generic `--log-file`
  line (section 5).
- **Receipt sinks:** a sink or any ancestor that is a reparse point is refused; a capped sink owned by
  another user, a label below Medium or without NO_WRITE_UP (since plan 126.1-73 whatever its flags), or a non-trusted ancestor makes
  the sink Legacy (agent sessions refuse it); a Legacy sink logs one `nono_security` warning per sink
  path per process; a Legacy sink with a broad grant is refused for every session; the base is the OS
  known folder, never the `%PROGRAMDATA%` text.
- **Teardown:** non-agent sessions that wrote a chain record now drain the job (terminate surviving
  descendants) before releasing their chain hold; `.agent.json` gets the bounded removal; a `Refused`
  projection is written after every won removal; both stale warnings have new texts (section 4).
- **Proxy:** a token response with trailing data, a duplicate key or a mid-parse error is still
  refused, now with the value zeroized; a response whose token sits under a dotted key, an index-shaped
  key or an empty key that collides with a configured path is now REFUSED (`502`, one deny) instead of
  forwarded; `expires_in` above 365 days is clamped; the capture relay's client-write failure and
  deadline are now `log_allowed` events with `capture_context`; the reverse upstream-write 502 is bounded
  at 5 s.
- **Profiles:** `agent.user_key` may not name a variable in `SINK_ENV_NAMES`.
The same items are recorded in `deferred-items.md` ("From plan 126.1-71").

**Added by the round-7 gap closure (plans 126.1-72 to 126.1-87), consumer-visible:**
- **`nono receipt verify` (Windows)** reports the sink's own verdict: a human `sink:` line
  (`sink: Hardened` / `sink: Legacy (<reason>)` / `sink: unclassified (<detail>)`) and the JSON fields
  `sink_shape` (`Hardened` | `Legacy` | `unclassified`) and `sink_reason`. On a sink that is NOT Hardened
  every verified segment's provenance is `legacy-sink` (top level and per segment, legacy segments
  included), never `protected`; on a Hardened sink the provenances are unchanged (`protected`,
  `legacy-unprotected`). Three new FAILED reasons: `FAILED (foreign: the segment carries a mandatory
  label below Medium (written by a low-integrity process))`, `FAILED (foreign record: a record names
  another session)` and `FAILED (foreign record: a record's entry path does not match the segment kind)`.
  Segments written under the broker's `unknown-session` filename fallback now FAIL (their records carry
  the raw session id). **Frozen pre-migration segments:** the operator's 2026-10-26 freeze gave 379
  pre-plan-45 sessions an explicit, protected DACL that the round-6 classifier called foreign; since
  plan 126.1-78 that exact shape is `LEGACY` again (`legacy-unprotected` on a Hardened sink). Measured
  read-only on this host's real sink: before, 379 `FAILED (foreign: 2 ACEs ...)` and 42 protected; after,
  of 422 sessions, 0 foreign, 354 `legacy-unprotected`, 43 `protected` and the 25 historical
  MISSING-broker sessions of plan 62 (unchanged). No session reads `legacy-sink` on this host: the real
  sink is Hardened.
- **Launches:** a PTY launch (`BrokerLaunch`) or a `LowIlPrimary` launch is REFUSED beside a receipt sink
  that is not Hardened, with the `EnforcementReceiptEmitter` reason and the setup block (section 5),
  whatever `RequireReceipts` says. The broker applies the same verdict-only rule before its `Ran` write:
  on a non-Hardened sink it writes a `Refused` broker record instead of `Ran` (no `Ran` record exists for
  a child that never ran). A non-agent session refused at that Gate-stage step gets no corrective
  `Refused` record. On a Hardened sink nothing changes (measured `decision_ok=true` for both arms on this
  host).
- **LegacyUnguarded receipts:** on a `Legacy(ForeignOwner)` or `Legacy(UntrustedAncestor)` sink whose
  labels pass, a non-agent session, the daemon or the broker now WRITES its receipt with no guard write
  and one warning with the remedy (`receipts are still written to it, but whoever owns the sink or
  controls an ancestor of it can rename or delete them`); before, no receipt was written there.
- **The setup block is 13 lines** (9 under a system-directory parent): the parent gains `icacls '<parent>'
  /reset`, and the freeze and the listing test the `ReparsePoint` attribute, so hard-linked records are
  frozen. The agent ancestor remedy is 13 (parent) or 17 (higher ancestor) lines, and the profile-object
  remedy 4 lines with `/reset`.
- **The Legacy guard's label is Medium `NO_WRITE_UP`** (read back; Legacy sinks only). It replaces a Low
  label an older nono left on a Legacy sink at the next write this account can guard. The real sink is
  Hardened and untouched by it (the Hardened branch writes nothing).
- **The broad-grant refusal covers the ancestors:** a Legacy sink is refused when any walked ancestor
  grants Everyone, Authenticated Users, Users or Interactive a re-ACL or delete right, with a hint naming
  that ancestor.
- **Chain files:** every chain-file open refuses a reparse point (a file symlink at a chain-file name is
  refused by the writer, the holds and verify); resume refuses a segment whose last record names another
  session; chain-file read and create failures say "read" or "create" and carry the sink remedy.
- **Teardown:** a sink guard alone now drains the job before release; a non-agent session whose gate
  wrote no chain record gets no hold warning; on a console close the handler waits on `run_lock` at most
  4.5 s after the event and the main thread's revoke and stale retry are shortened (HANDLER-FIRST 4.0 s,
  MAIN-FIRST 3.56 s, each plus 0.5 s slack).
- **Proxy:** CONNECT and the external tunnel record `log_allowed` BEFORE the client's `200`; the capture
  relay records before its client write; the reverse streaming and forward-HTTP records are emitted by a
  drop guard, so a shutdown that cancels a stalled client write still leaves exactly one record (with
  status 502 if no first chunk arrived).
The same items are recorded in `deferred-items.md` ("From plan 126.1-88").

**Added by the round-8 gap closure (plans 126.1-90 to 126.1-97), consumer-visible:**
- **`nono receipt verify` (Windows) exit codes:** 0 only when every segment verified on a Hardened sink;
  **2** (`ActionRequired`) when every segment verified on a Legacy sink; 1 for any failure, an unclassified
  sink included (it reads no segment: `FAILED (not read: the sink could not be held and classified)`).
  **A consumer that tested exit 0 alone on a Legacy or user-owned sink now sees 2.** Key on the JSON
  `sink_hardened` field plus the exit code: 2 is also clap's usage-error code (`nono receipt verify
  --help`, EXIT CODES). The legacy-sink Result line now starts `Result: verified, but the sink is not
  hardened (exit 2):`.
- **New JSON fields:** `sink_hardened`, `sink_owner_sid`, `session_writer_sid` (the last two information
  only).
- **The verify verdict no longer depends on who runs verify:** a user-owned sink is
  `Legacy(ForeignOwner)` for every verifier. **The creator of an auto-created (user-owned) sink now sees
  `legacy-sink`** (exit 2) for sessions that read `protected` before. This host's real sink is owned by
  Administrators and still verifies Hardened.
- **Segment names are probed without following links,** through the held sink: a segment name that is a
  junction, symbolic link or directory is `FAILED (foreign: ...)`, never read.
- **`show` and `list` (Windows):** `show` prints `provenance: protected (writer <sid>)` or `provenance:
  legacy (owner <sid>)` before each segment's records, or `FOREIGN: not shown (<reason>)` instead of them,
  and `show --json` carries a per-segment `provenance` (`protected` | `legacy` | `foreign`); `list` shows a
  link, a directory or a foreign segment as a `FOREIGN: not shown (<reason>)` row. A sink that cannot be
  held and classified shows nothing.
- **The LegacyUnguarded hint** gains the time-of-check clause, and every printed setup block's freeze
  note gains the hard-link side effect (no command line changed).
- **Proxy audit:** a cancellation during an upstream request write or during the capture relay's
  buffered read now leaves exactly one record (502 if no first chunk arrived), and a failed write is one
  denial with no allow (section 3 (e)).
The same items are recorded in `deferred-items.md` ("From plan 126.1-98").

### [ASSUMED] ledger

| ID | Assumption | Owner who must confirm | State |
|---|---|---|---|
| A1 | Popeye wire format: paths, `Authorization: Bearer <user key>`, JSON field names, RFC 3339 `expires_at`, DELETE revoke (section 6.5); `on_behalf_of` agent-shape refusal | popeye owner | `[ASSUMED]`, isolated in `mod wire` |
| A2 | Injected header on gateway/hometown/olive is `Authorization: Bearer <agent key>` | gateway, hometown and olive service owners | `[ASSUMED]`; header constant `INJECT_HEADER` in `session_route.rs` |
| A3 | AppContainer child can traverse `%PROGRAMDATA%\nono\receipts` after grants on the per-session directory; ancestors may need an admin grant | nono owner (measure); Liam (O1 run) | `[ASSUMED]`, unmeasured; moot while AppContainer is refused for agent sessions |
| A4 | Create, write, then apply a protected DACL keeps the creating handle writable and blocks fresh writes | nono owner | Measured (`126.1-SPIKE-ACL.md`) |
| A5 | Every detached shape (`--detached`, internal supervisor, `NONO_DETACHED_LAUNCH`) is refused for agent sessions | nono operator | Implemented in `nono run` and in the foreground preflight; operator confirms |
| A6 | `agent.services.gateway` is required for every agent profile; it is exempt from the allowlist rule **only when it is not in `inject_on`**, and checked like any other service when it is | nono operator, Liam owner (Liam's profile must add it) | Implemented (updated by plan 126.1-17); operator confirms |
| A7 | Directory ACL grants the supervisor create/delete-child for `.end.json`; the child's protection is the `WriteRestricted` arm, `OW` ACEs and the supervisor record hold (6.2) | nono operator | Implemented and live-measured for `WriteRestricted` (plan 126.1-19); operator confirms |
| A8 | `AgentKeyInjection` uses `ConfirmedByEnforcingComponentReport` with its own evidence channel | nono owner | Implemented (`layer_registry.rs`) |
| A9 | After a successful mint, a launch refused later still revokes, writes a `Refused` receipt if none exists, and writes `.end.json`; `.agent.json` absent | nono operator | Implemented (plan 126.1-20); operator confirms |
| A10 | Refuse an `expires_at` in the past or beyond requested TTL + 60 s | popeye owner | Implemented (`EXPIRY_SLACK_SECS`, `validate_minted`, `agent_session.rs`) |
| A11 | `--purpose` without an agent profile refuses (stricter than spec); agent profile without `--purpose` refuses (spec) | spec owner | Implemented |
| A12 | `AgentId` has the single variant `liam`; unknown `agent_id` refuses | spec owner | Implemented (`AgentId`, `AgentId::parse`, `receipt.rs`) |
| A13 | The allowlist check uses the proxy's own matcher (`HostFilter::try_new_strict` + `check_name`) | nono owner | Implemented; wildcard, spelling, lookalike and apex cases tested (plan 04) |
| A14 | OWNER RIGHTS ACE removes the owner's implicit WRITE_DAC | nono owner | Measured. First read as "therefore not used"; plan 126.1-19 uses the effect deliberately: `OW` on every file at creation and on the directory at the seal, after every grant (6.2) |
| A15 | An agent session may run only on a token arm that has been measured; the allowlist is `AGENT_SESSION_MEASURED_ARMS` = `[WriteRestricted]` | nono owner | Implemented (plan 126.1-18); adding an arm needs a live measurement |
| A16 | `user_key` may come only from `env://`; `keyring://` is excluded because a `WriteRestricted` child can read Credential Manager | nono owner | Measured 2026-10-23 (plan 126.1-21) |
| A17 | An agent block is honoured only from the top level of one local user profile file: the user profile directory, or an explicit file that is an absolute path, not a link, outside the package store and every session write grant, and (Windows) directly inside `C:\ProgramData\nono\profiles` with SYSTEM, Administrators or TrustedInstaller ownership of the file, its directory and every ancestor (`C:\ProgramData\nono` included) and non-admin trustees limited to read/execute (6.4). The file is self-contained: no `extends`, hooks, packs, dynamic tokens or non-built-in environment templates (6.4) | nono operator | Implemented (plans 126.1-21, 126.1-24, 126.1-25, 126.1-35, 126.1-36, 126.1-43); operator confirms and creates the locked-down directories; the user-profile-directory origin has no ACL test (residual in 6.4) |
| - | JSON field names of the `agent` block and the 86400 s TTL cap (section 6.4) | Liam owner (profile), spec owner | `[ASSUMED]` translation |
