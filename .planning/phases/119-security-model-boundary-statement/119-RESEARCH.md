# Phase 119: Security-Model Boundary Statement + State-of-the-Art Decision Log - Research

**Researched:** 2026-09-07
**Domain:** Windows security documentation (falsifiable boundary claims) + a class-based discovery test over `nono-proxy` + a live Windows access-control probe + one product-visible pointer string
**Confidence:** HIGH for code-anchored facts (all grepped/read this session, line numbers current); MEDIUM for the D-15 discovery-test design (a genuinely clean property does not exist — see below, flagged explicitly); LOW/UNVERIFIED for the D-08 probe's actual measured OUTCOME (not run this session — this is research, not execution) and for the D-10 shell-defect root cause (not diagnosed this session — out of scope for research, in scope for the plan's diagnosis task).

## Summary

Phase 119 is mostly a writing task anchored to code that already exists and was independently re-verified this session — every citation in `119-CONTEXT.md`'s `<canonical_refs>` was re-grepped and is accurate to within a few lines (see per-item corrections below). The three requirements decompose cleanly: BOUND-01/02 are a new docs page plus two small cross-links, BOUND-03 is a `proj/` ADR with six prose rulings. Two items carry real engineering risk and should be sequenced first, exactly as CONTEXT's own "Ordering hint" says: **D-15** (the class-based discovery test over `nono-proxy`'s payload-touching call sites) and **D-08** (the live PPL/supervisor-posture probe).

For D-15, the ground truth is narrow and precise: exactly **two production (non-test) call sites** in `crates/nono-proxy/src/reverse.rs` parse the HTTP wire body as JSON (`serde_json::from_slice` at `:2060` inside `relay_response_with_capture`, and at `:2260` inside `resolve_capture_request_body`), each paired with a `serde_json::to_vec` re-serialization (`:2112`, `:2272`). Three sibling functions in `crates/nono-proxy/src/capture.rs` (`rewrite_response_fields:178`, `reject_unrewritten_token_fields:227`, `resolve_request_nonce_fields:331`) operate on the already-parsed `Value` and do the actual declared-field mutation. **The honest limit, stated plainly per the anti-patterns list: there is no type-level or structural property that provably catches every possible future body-touching site.** The `serde_json::from_slice`/`to_vec`-on-body-bytes signal is real and mechanical (not a function-name allow-list — a differently-named function that parses the body the same way is still caught), but a hand-rolled byte-level search/replace directly on the raw `&[u8]` (no JSON parse) would not trip it. This gap is disclosed below rather than concealed; the recommended design is the closest workable property, not a fabricated stronger one. This repo has an exact reusable idiom for this shape — `crates/nono-cli/tests/receipt_content_free_scan.rs` — that discovers by parsing real source text fresh every run and proves itself with an **in-memory synthetic source string** perturbation (no real-file edit-and-revert needed).

For D-08, no code in the tree today gives the supervisor any self-protection: a repo-wide grep for `PROCESS_VM_WRITE`, `SetThreadContext`, `ProcessProtectionLevelInformation`/`PROTECTION_LEVEL`, and PPL-related APIs returns **zero hits** anywhere in `crates/`. Every existing `OpenProcess` call in the tree requests only `PROCESS_QUERY_(LIMITED_)INFORMATION`, never a write-capable access mask. This means the PPL ruling's "measured supervisor posture" (D-08) is being measured against a system with **no explicit hardening at all** — the honest expectation, subject to actual measurement, is that today's only protection is the **implicit** Windows Mandatory Integrity Control (MIC) `NO_WRITE_UP` policy on process objects, which the fork has not itself asserted or tested. CONTEXT explicitly forbids asserting this from the model; a live probe is required. This research lays out the probe design (which arm to run under, which PID-discovery mechanism, exactly which `OpenProcess` masks) but does not execute it — that is plan/execution work.

**Primary recommendation:** Sequence D-15's discovery test and D-08's live probe first (both have unknown-shape outcomes that the writing depends on), then write `docs/cli/internals/security-boundary.mdx` + `proj/ADR-119-windows-technique-decision-log.md` against the now-settled facts, then the two cross-link edits, then the D-04 pointer (recommend the run banner, not `nono receipt verify` — see below), then D-10's time-boxed shell diagnosis last (it is independent of everything else and has its own stop condition).

## Phase Requirements

| ID | Description | Research Support |
|----|-------------|------------------|
| BOUND-01 | Security model states nono governs destination/credential/containment, not payload; the allowlisted-host exfiltration case named explicitly | D-09's per-path split verified against real code (`resolve_capture_request_body`, `relay_response_with_capture`); D-15's discovery test pins the claim |
| BOUND-02 | Filesystem guarantee restated in shipped-mechanism terms; per-file read policy inside one directory named as not enforced, ADR-65 cited | Existing anchor re-verified at `layer_registry.rs:1009-1021` + `launch.rs:3833-3854`; ADR-65 §6 verdict text quoted verbatim below |
| BOUND-03 | Each of the six §4 techniques ruled in/out in writing with reasoning | Current-state grep findings for all six techniques (ETW, AppContainer capabilities, WFP layers, WDAC, HCS, PPL) reported below to ground each ruling |

<user_constraints>
## User Constraints (from CONTEXT.md)

### Locked Decisions

- **D-01:** A new dedicated published page, `docs/cli/internals/security-boundary.mdx`, is the canonical home for BOUND-01 and BOUND-02 together, linked from both existing security-model docs. `internals/` is deliberate (normally tracked; `docs/cli/development/` is gitignored-but-tracked).
- **D-02:** ADR-65 does not move; the new page quotes its literal §6 verdict text (not a paraphrase) and cites `.planning/architecture/adr-65-minifilter-go-no-go.md` as provenance. Do not relocate ADR-65 into `proj/`.
- **D-03:** Cross-link both existing docs (`docs/cli/internals/security-model.mdx`, `docs/cli/development/windows-security-model.mdx`) to the new page. `internals/security-model.mdx` additionally gains one sentence stating it describes the Unix backends and pointing to the Windows model. A full cross-platform reconcile is explicitly deferred.
- **D-04:** One durable pointer from the running product to the boundary doc — e.g. a line in `nono receipt verify` output or the run banner. This is what makes 119 a code phase. Scope discipline: **one** pointer only.
- **D-05:** One `proj/ADR-119-windows-technique-decision-log.md` (the ADR-116 shape: verdict + reasoning + reversal trigger) plus a compact summary table on the published page linking to it.
- **D-06 (corrects a stale rule):** New ADRs go in `proj/`, not `.planning/architecture/`. D-46-A2's old rule is superseded in practice (ADR-74/86/87/98/100/108/111/112/113/114/116 all live in `proj/`). ADR-119 goes in `proj/`. Do not "fix" ADR-65's path to match this, and do not put ADR-119 in `.planning/architecture/` to match D-46-A2.
- **D-07:** Each ruling = verdict + reasoning + a **named reversal trigger** (a condition that would reopen it) — the ADR-116 shape (5 reversal triggers there). The six techniques, verbatim from `.planning/NONO_WINDOWS_DESIGN_REVIEW_FUTURE_PHASE_v0.1.md` §4: Windows Sandbox / Windows Server Containers (HCS); Restricted User Mode / Protected Process Light (PPL); WFP ALE layers beyond connect-time; ETW as an enforcement-adjacent escape-attempt signal; AppContainer capability profiles as positive grants; WDAC for exec gating.
- **D-08:** The PPL ruling records a **MEASURED** supervisor posture, not a reasoned one. Probe from a contained child whether the supervisor process can be opened for `PROCESS_VM_WRITE` / `PROCESS_TERMINATE` / `SetThreadContext`, and record what actually came back. Do not assert from the mandatory-integrity model. Host note: the dev session is non-elevated, but a Low-IL → Medium-IL open-process probe does not require elevation — this IS locally measurable; do not defer to CI.
- **D-09:** The payload claim is stated PER PATH, not flat: CONNECT/tunneled routes are payload-blind by construction; reverse-proxy routes terminate TLS and read/rewrite specific declared fields (credential injection, Phase 114 capture resolution via `resolve_capture_request_body()` in `handle_reverse_proxy`'s real request-body path). nono inspects and polices no content.
- **D-10:** Time-boxed root cause first on the carried `nono shell` defect, then branch: in-process failure we control → fix it; OS refusal (structural wall) → record as a named limit under BOUND-01. Current evidence: child spawns, broker blocks in `WaitForSingleObject`, keystrokes never echo, no `child exited` line — distinct from the historical `0xC0000142` block.
- **D-11:** The cutoff for D-10 is evidence-based, not clock-based: stop when the failing call is identified or root cause is provably not reachable from this host.
- **D-12:** Blast radius (every Windows broker-path user vs. only this dev host) must be established as part of root cause, before either D-10 branch fires.
- **D-13 (harness gotcha):** `nono` prefers `$PWD` over `current_dir()` (`sandbox_prepare.rs:403-415`); git-bash's exported `PWD` leaks through PowerShell and overrides `-WorkingDirectory`. Any repro script must `Remove-Item Env:PWD` first.
- **D-14:** Pin only the falsifiable claims. BOUND-01's per-path payload claim (D-09) gets a discovery-based test. BOUND-02 reuses the existing anchor — no second test. BOUND-03's six rulings stay prose (a ruling is a decision; no code falsifies it).
- **D-15 (BLOCKING on the discovery test):** Built BY CLASS, with a perturbation proof. The test enumerates payload-touching sites by class across the proxy crate — anything that reads or mutates a request/response body — never by naming known functions. The plan MUST include a perturbation proof: introduce a synthetic new payload-touching call site, confirm the test goes RED, revert. A by-name allow-list of today's call sites is explicitly rejected.

### Claude's Discretion

- Exact nav slug and `docs/docs.json` placement for `security-boundary.mdx`.
- Exact wording of the one-sentence Unix-scope disclaimer (D-03).
- Which surface carries the single product pointer (D-04) — `nono receipt verify` output vs. the run banner — chosen by whichever is more durable and lower-noise.
- Section ordering within `proj/ADR-119`.

### Deferred Ideas (OUT OF SCOPE)

- Full cross-platform reconcile of `docs/cli/internals/security-model.mdx` (one-sentence disclaimer only, D-03).
- Surfacing every stated limit at its own point of use (only **one** pointer, D-04).
- Six separate technique ADRs instead of one `ADR-119`.
- Per-technique cost/benefit scoring tables in ADR-65's shape.
- A doc↔ADR consistency meta-test (page summary table vs. ADR-119 row count/verdicts) — rejected as more machinery than the prose is worth.
- Publishing ADR-65 itself as a docs page (creates a second copy that can drift; D-02 quotes inline instead).
- Three reviewed-but-not-folded todos: `20260611-msi-vcredist-prereq.md`, `20260611-poc-cert-broker-clean-host.md`, `20260816-ci-gates-outlived-their-scope.md`.
</user_constraints>

## Architectural Responsibility Map

| Capability | Primary Tier | Secondary Tier | Rationale |
|------------|-------------|----------------|-----------|
| Boundary statement (BOUND-01/02) | Docs (published site) | CLI (D-04 pointer) | The claim must be discoverable without reading source; the CLI pointer is the "an operator who never opens docs" bridge |
| Payload-touching discovery test (D-15) | `nono-proxy` crate (`crates/nono-proxy/tests/`) | — | The class being enumerated (JSON body parse/reserialize) lives entirely inside this crate; a `nono-cli`-side test would not see it |
| PPL/supervisor-posture probe (D-08) | Windows exec layer (`crates/nono-cli/src/exec_strategy_windows/`) | Core (`crates/nono/src/sandbox/windows.rs` for token/AppContainer primitives) | The probe needs to run AS a contained child spawned by one of the existing `WindowsTokenArm` arms, and needs the supervisor's real PID |
| Six-technique decision log (BOUND-03) | Docs (`proj/` ADR + published summary table) | Windows exec layer (grounding facts only, no new code) | A ruling is a decision, not an enforcement mechanism; D-14 explicitly keeps this prose-only |
| Carried `nono shell` defect (D-10) | Windows exec layer (`pty_proxy_windows.rs`, `exec_strategy_windows/launch.rs`, `nono-shell-broker/src/main.rs`) | Docs (BOUND-01, if ruled OS-refusal) | Either a code fix in the ConPTY pump/broker path, or a recorded limit on the new page — the branch is decided by where root cause lands |

## Standard Stack

No new external dependencies are introduced by this phase. All Windows FFI surfaces needed (`OpenProcess`, `PROCESS_VM_WRITE`, `PROCESS_TERMINATE`, thread-context APIs) are already reachable through the existing `windows-sys = "0.59"` dependency with its already-enabled feature sets:

- `crates/nono-cli/Cargo.toml:169` — `Win32_System_Threading` is already enabled (used today for `PROCESS_QUERY_LIMITED_INFORMATION` opens in `agent.rs`, `audit_session.rs`, `classify_runtime.rs`, `rollback_session.rs`, `hook_runtime_windows.rs`, `exec_strategy_windows/supervisor.rs`). [VERIFIED: read Cargo.toml]
- `crates/nono/Cargo.toml:92` — same feature already enabled core-side. [VERIFIED: read Cargo.toml]

No `Cargo.toml` edit is anticipated for D-08's probe. If the probe code needs `PROCESS_SET_THREAD_CONTEXT` / `THREAD_SET_CONTEXT` constants for the `SetThreadContext` leg specifically, confirm those symbols resolve under the already-enabled `Win32_System_Threading` feature before writing code (they do, per the `windows-sys` 0.59 module layout, but this was not compiled and verified this session — mark `[ASSUMED]` in the plan and confirm via `cargo check` early in execution, not late).

## Package Legitimacy Audit

**Not applicable.** This phase adds zero new external packages/crates. No `slopcheck`/registry verification is required. If the plan discovers it needs a new dependency for the D-08 probe (unlikely — see above), route it through the standard Package Legitimacy Gate at that point.

## Architecture Patterns

### D-15: The payload-touching call-site class in `crates/nono-proxy/`

**Ground truth (all VERIFIED by direct grep/read this session, current line numbers):**

Production (non-`#[cfg(test)]`) sites that parse or re-serialize the HTTP wire body as JSON, in `crates/nono-proxy/src/reverse.rs`:

| Site | Function | What it does |
|------|----------|---------------|
| `reverse.rs:2060` | `relay_response_with_capture` | `serde_json::from_slice` — parses the **response** body into a `Value` |
| `reverse.rs:2112` | `relay_response_with_capture` | `serde_json::to_vec` — re-serializes the rewritten response `Value` back to wire bytes |
| `reverse.rs:2260` | `resolve_capture_request_body` | `serde_json::from_slice::<Value>` — parses the **request** body into a `Value` |
| `reverse.rs:2272` | `resolve_capture_request_body` | `serde_json::to_vec` — re-serializes the rewritten request `Value` back to wire bytes |

Field-level mutation/read helpers (operate on an already-parsed `Value`, called only from the two sites above), in `crates/nono-proxy/src/capture.rs`:

| Site | Function | Role |
|------|----------|------|
| `capture.rs:178` | `rewrite_response_fields` | mutates declared response fields (mints phantom for a real token) |
| `capture.rs:227` | `reject_unrewritten_token_fields` | reads declared fields, fails closed if a rewrite did not happen |
| `capture.rs:331` | `resolve_request_nonce_fields` | mutates declared request fields (resolves a phantom back to real, admission-scoped) |

Header-mutating sites (a **separate class** — credential injection, not body access), all in `reverse.rs`: `inject_credential_for_mode` (`:3743`), `filter_headers` (`:1304`), `validate_phantom_token*`/`transform_*` family (`:3484`-`:3743`). These never touch the body.

Call-graph confirmation: only `handle_reverse_proxy` (`reverse.rs:94`) calls `resolve_capture_request_body` (verified — it is the sole call site outside tests, at `:424`). `handle_spiffe_route` (`:555`) and `handle_spiffe_assertion_credential` (`:906`) read a request body for forwarding but do **not** call `resolve_capture_request_body` — they only reach the response-side `relay_capture_if_declared`/`relay_response_with_capture`. This matches D-09's claim precisely: the request-body rewrite is a `handle_reverse_proxy`-only path today, not a uniform property of every reverse-proxy route. [VERIFIED — grepped all three handler bodies]

**The class-defining property (recommended, with an honest limit stated):**

> Any function in `crates/nono-proxy/src/*.rs` (excluding `#[cfg(test)]` modules) that calls `serde_json::from_slice` / `serde_json::from_str` on bytes/text that originated as an HTTP request or response body (as opposed to a header, a JWT claim payload, or test-fixture literal), OR calls `serde_json::to_vec` / `serde_json::to_string` to produce replacement wire bytes for that body.

This is **not** a by-name allow-list: a brand-new function with an entirely new name that does the same thing (`serde_json::from_slice` on a body-derived byte slice) is caught by the same textual scan, because the scan keys on the **call**, not the enclosing function's identity. A perturbation test that adds a synthetic new function calling `serde_json::from_slice` on a `body`-shaped argument, elsewhere in the (synthetic, in-memory) source text, must flip the test from green to red — this is directly testable using the same in-memory-source-string technique `receipt_content_free_scan.rs` already uses (see Code Examples below).

**The honest gap (state plainly, per the anti-patterns list):** this property does not catch a hypothetical future site that touches body content **without** going through `serde_json` — e.g., a raw string/byte search-and-replace directly on the `&[u8]` (regex substitution, a hand-rolled parser, a different serialization format). No purely textual, no-`regex` scan of this codebase's existing house-pattern shape can prove the absence of *any possible* body-touching mechanism; it can only prove the absence of *this specific, currently-exclusive* mechanism (JSON-value parse/mutate/reserialize), which happens to be the ONLY mechanism this crate uses today for body content (confirmed: no other body-parsing library — no `regex`, no `nom`, no manual byte-splicing on `body`/`body_bytes` variables — appears in `nono-proxy/src/` outside chunked-transfer-encoding framing, which is intentionally content-blind). Document this limit directly in the ADR/page rather than implying total coverage. If the planner wants stronger coverage, the two options are (a) accept this documented gap (recommended — matches the "declared fields" framing D-09 already uses, which is itself scoped to the JSON-rewrite mechanism), or (b) widen the scanned-token set to also flag any function whose signature takes a raw `body: &[u8]`/`buffered_body: &[u8]` parameter and does anything with it besides forward/measure/frame it — this is a strictly noisier heuristic (it will also flag `decode_chunked_body`/`chunked_body_complete`, which are framing-only and must be allow-listed by an explicit, named, commented exception, not silently excluded). Recommend (a) for this phase; note (b) as a documented alternative in the ADR's reversal-trigger language ("if a non-JSON body-touching mechanism is ever added, this test's property no longer applies and must be revisited").

**Reusable discovery/perturbation idiom (VERIFIED — read in full):** `crates/nono-cli/tests/receipt_content_free_scan.rs` is the closest existing precedent, though it is in the wrong crate (it's `nono-cli`-side; a D-15 test belongs in `crates/nono-proxy/tests/`, a directory that already exists and holds `spiffe_integration.rs`). Its shape, directly transferable:
1. A `read_*_source()` helper does `std::fs::read_to_string` fresh every run — never `include_str!` (which would compile the scanned text into the test binary and defeat "discovers, never assumes").
2. A parsing function (`field_types_in_struct` there; would be a "find every `serde_json::from_slice`/`to_vec` call outside `#[cfg(test)]` blocks, with surrounding function name and byte offset" function here) that **panics loudly** if it finds nothing — never silently returns empty (the Phase 115 V-01 lesson, applied to false negatives as well as false positives).
3. A positive test asserting the CURRENT real source produces exactly the expected/allow-listed set of sites (today: the 4 reverse.rs + 3 capture.rs sites above).
4. A **perturbation-proof test** that feeds a **synthetic in-memory string literal** (not a real file edit) containing an extra, differently-named function with the same `serde_json::from_slice`-on-body-bytes shape through the SAME parsing function, and asserts the scan flags it. This satisfies D-15's "introduce a synthetic new payload-touching call site, confirm RED, revert" requirement without ever touching the real tree (the "revert" is simply that the perturbation only ever existed as a Rust string literal inside the test).
5. A converse-proof test (allow-listed-only synthetic input passes) to guard against a vacuously-red or vacuously-strict scanner.
6. A `#[should_panic]` discovery-failure guard.

`crates/nono-cli/tests/layer_registry_meta_test.rs` and `layer_registry_selfcheck.rs` establish the sibling `CARGO_MANIFEST_DIR` + `workspace_root()` house pattern for locating files across crate boundaries from an integration test — directly reusable since the D-15 test (in `nono-proxy/tests/`) needs to read `nono-proxy/src/reverse.rs` and `nono-proxy/src/capture.rs`, both inside its own crate's `CARGO_MANIFEST_DIR`, actually simpler than the cross-crate case those two files handle.

**Test-selector note (host constraint):** the D-15 test must run under `cargo test -p nono-sandbox-proxy --test <new_test_name>` — `nono-sandbox-proxy` is the real package name (`crates/nono-proxy/Cargo.toml:2`), not `nono-proxy`. [VERIFIED]

### D-08: The live PPL / supervisor-posture probe

**Containment arms that exist (VERIFIED, `crates/nono-cli/src/exec_strategy_windows/launch.rs:1335-1437`):**

```rust
// Source: crates/nono-cli/src/exec_strategy_windows/launch.rs:1335 (verbatim enum, comments trimmed)
pub(crate) enum WindowsTokenArm {
    Null,             // CreateProcessW with null token — Phase 15 detached path
    WriteRestricted,  // WRITE_RESTRICTED + per-session restricting SID — non-PTY supervised default
    LowIlPrimary,     // Low-IL primary token — legacy Direct-path fallback, structurally unreachable today
    BrokerLaunch,     // nono-shell-broker.exe (Medium IL) self-degrades to Low IL — PTY+supervised path
    BrokerLaunchNoPty,// same broker, anonymous-pipe stdio instead of ConPTY — Phase 51 profile opt-in
}
```

Selection cascade (`select_windows_token_arm`, `launch.rs:1394-1437`, VERIFIED): `is_detached` → `Null`; `has_pty` → `BrokerLaunch` (this is `nono shell`'s arm); `prefers_low_il_broker && has_session_sid` → `BrokerLaunchNoPty`; `has_session_sid` → `WriteRestricted` (**this is `nono run`'s default, non-PTY, non-opt-in arm**); `caps_demand_low_il` → `LowIlPrimary`; else → `Null`.

**Which arm the probe should run under:** `WriteRestricted` is the default for a plain `nono run` and is the simplest to reproduce locally (no broker process, no ConPTY). Under this arm the supervisor (`nono.exe` itself, Medium-IL, unsandboxed) directly constructs a `CreateProcessAsUserW` child carrying a restricted token + per-session restricting SID (`restricted_token.rs`) — the child is **not** integrity-lowered (WRITE_RESTRICTED tokens keep Medium IL; the write-deny mechanism is the restricting-SID list, not MIC). This matters for the probe design: a `WriteRestricted` child is Medium-IL, same as the supervisor, so MIC's `NO_WRITE_UP` would **not** apply between them — only the restricted-SID DACL-intersection mechanism would. **This makes `WriteRestricted` the WRONG arm to validate the PPL/MIC question** — it validates a different (DACL-based) mechanism.

The arm that actually exercises the MIC `NO_WRITE_UP` boundary D-08 is asking about is `BrokerLaunch`/`BrokerLaunchNoPty`, where the final contained child runs at **Low integrity** (`nono::create_low_integrity_primary_token`, invoked inside `nono-shell-broker.exe`) while the supervisor (`nono.exe`) stays at Medium. Recommend probing from a `BrokerLaunchNoPty` child (no ConPTY plumbing needed, avoids entangling with the D-10 shell-rendering defect) rather than `BrokerLaunch` (PTY path, currently broken per D-10's evidence). `BrokerLaunchNoPty` requires the `windows_low_il_broker`/profile opt-in path (`prefers_low_il_broker`) — confirm which CLI flag or profile field flips this before designing the repro (not traced further this session; flag as an open question below).

**Learning the supervisor's PID from inside the child:** no existing env-var mechanism (`NONO_SUPERVISOR_PID` or similar) was found — grepped `crates/nono-cli/src/exec_strategy_windows/` and `crates/nono-shell-broker/src/` for `NONO_SUPERVISOR_PIPE`/`supervisor_pid`/`GetCurrentProcessId`/`ParentProcessId` and found nothing. [VERIFIED — zero hits] Two viable options, neither requiring nono code changes:
1. The probe binary calls `NtQueryInformationProcess(ProcessBasicInformation)` on itself to read `InheritedFromUniqueProcessId` (its immediate parent — which for `BrokerLaunchNoPty` is `nono-shell-broker.exe`, not `nono.exe`; you would need to walk up one more hop via `CreateToolhelp32Snapshot`/`Process32First`/`Process32Next` to find the broker's own parent, the actual `nono.exe` supervisor). This is self-contained, no support needed from nono, and does not require elevation.
2. Temporarily instrument the probe scenario only (not shipped code) by having the test harness pass the supervisor's own `GetCurrentProcessId()` result to the child via an env var the harness controls (e.g. a test-only `NONO_TEST_SUPERVISOR_PID`), sidestepping the process-tree walk entirely. Simpler and less likely to entangle with unrelated process-tree edge cases (session isolation, broker respawn). **Recommended** for a one-shot measurement; option 1 is more "as an attacker would actually do it" if the ADR wants to describe a realistic attack path rather than a lab measurement.

**Exactly what to call:** `OpenProcess(PROCESS_VM_WRITE, FALSE, supervisor_pid)`, `OpenProcess(PROCESS_TERMINATE, FALSE, supervisor_pid)`, and for the `SetThreadContext` leg, `OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SUSPEND_RESUME, FALSE, supervisor_pid)` followed by an attempt to open one of its threads (`OpenThread(THREAD_SET_CONTEXT, ...)`) — `SetThreadContext` needs a thread handle, not a process handle, and enumerating the supervisor's live thread IDs from a Low-IL process is itself worth recording as a sub-finding (it may succeed even if `OpenProcess` for a write mask fails, since `Thread32First`/`Thread32Next` via `CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)` is a system-wide snapshot not gated by IL in the same way). Record the exact `GetLastError()` for every failed call, not just success/failure — CONTEXT's own emphasis is "record what actually came back."

**Elevation check (host constraint, D-08's explicit non-defer instruction):** all of the above (`OpenProcess`, `OpenThread`, `CreateToolhelp32Snapshot`) are ordinary user-mode calls; none require `SeDebugPrivilege` or Administrator elevation to attempt — they can fail with `ERROR_ACCESS_DENIED` (which IS the expected/interesting result), but the attempt itself does not need elevation. This confirms CONTEXT's D-08 host note. [UNVERIFIED — this is standard, well-documented Win32 behavior (MIC/DACL checks happen inside `OpenProcess` itself, not via a separate elevation gate), but it was not exercised live this session; the plan's probe task should confirm on first run rather than assume, per this project's "verify before asserting" discipline.] The one part of D-08 that plausibly DOES need elevation-adjacent care: if the probe wants to prove a NEGATIVE (`SeDebugPrivilege` disabled, so no bypass is available), it should also record whether the supervisor process is running with `SeDebugPrivilege` enabled in its own token (an Administrator session has it available; a plain user session does not) — this is a confound, not a blocker: a non-elevated dev session is actually the MORE representative real-world scenario, so record it as a feature of the measurement, not a gap.

**Existing self-protection (VERIFIED — zero hits):** grepped `crates/` for `PROCESS_VM_WRITE`, `SetThreadContext`, `ProcessProtectionLevelInformation`, `PROTECTION_LEVEL`, `ProcessProtection` — none found. Every existing `OpenProcess` call site in the tree (`agent.rs:218`, `audit_session.rs:328`, `classify_runtime.rs:161`, `rollback_session.rs:219`, `hook_runtime_windows.rs:492` [`PROCESS_ALL_ACCESS`, but this is a hook-runtime self-check, not the supervisor's own hardening], `exec_strategy_windows/supervisor.rs:5565`, `daemon_handle_baseline.rs:1081` [test-only]) requests read-only or unrelated access — none of them are the supervisor *requesting protection for itself*. **The supervisor today has no PPL request, no mitigation policy (`SetProcessMitigationPolicy`), and no restricted self-DACL.** This is the load-bearing fact for the ADR's PPL ruling: today's only barrier, if any, is MIC's implicit `NO_WRITE_UP`, unverified until D-08's probe runs.

**Reusable test pattern (VERIFIED, read in full):** `crates/nono-cli/tests/daemon_handle_baseline.rs:1040-1120` already spawns a real AppContainer child cross-tenant and does `OpenProcess`/`OpenProcessToken`/`DuplicateTokenEx` to prove access-denial boundaries between two AppContainer identities. This is the closest existing scaffolding for "spawn a real contained child, then attempt privileged operations from/against it and assert the OS's answer" — reuse its `spawn_appcontainer_child_for_test`-style helper pattern for the D-08 probe rather than writing spawn logic from scratch, adapted for the `BrokerLaunchNoPty` arm instead of AppContainer.

### The BOUND-02 anchor (re-verified, line numbers corrected from CONTEXT's scout)

CONTEXT cites `layer_registry.rs:1012-1018` and `launch.rs:3833-3851`. Re-verified this session:

- `crates/nono-cli/src/exec_strategy_windows/layer_registry.rs:1009-1021` — the full `MinifilterAbsence` `LayerRegistryEntry`. The justification string is at **`:1018`** (one line later than CONTEXT's range end, same string): `"ADR-65: no minifilter exists; per-file read policy inside one directory is explicitly not claimed"`. [VERIFIED]
- `crates/nono-cli/src/agent_daemon/launch.rs:3833-3854` — the `minifilter_absence_classifies_not_applicable_never_unconfirmed` test (CONTEXT said `:3833-3851`; the closing brace/assertion actually runs to `:3854`). [VERIFIED]
- Core-side citations, both confirmed exact as CONTEXT stated: `crates/nono/src/receipt.rs:74` and `:115`, `crates/nono/src/attestation.rs:117`. [VERIFIED]

D-14 says reuse this anchor and add no second test for BOUND-02 — no further action needed here beyond citing it accurately in the new docs page.

### D-04: Where the single product pointer goes

Two candidates, compared:

| Surface | File:line (emission) | Reachability | Noise | Testability |
|---------|----------------------|---------------|-------|-------------|
| `nono receipt verify` output | `crates/nono-cli/src/receipt_commands.rs:556` (`cmd_verify`) → `:565` (`cmd_verify_in_dir`) | **Windows-only** — `cmd_verify` calls `note_non_windows_platform()` (`:165-171`) which literally prints "enforcement receipts are Windows-only (D-18) — no receipt sink exists on this platform" on non-Windows and returns early; the command is functionally a no-op elsewhere [VERIFIED] | Low (only shown on explicit `nono receipt verify` invocation) | Already has a `#[cfg(test)]` module in the same file exercising `cmd_verify_in_dir` against fixture directories — a new line is easy to pin |
| Run banner | `crates/nono-cli/src/output.rs:34` (`print_banner`) → called from `crates/nono-cli/src/app_runtime.rs:248` and `:257` | **Cross-platform** — called unconditionally (unless `--silent`) from both the generic command path and `run_or_detach` (the `nono run`/`nono shell` entry point) [VERIFIED] | Currently 2 lines (`nono vX.Y.Z`); adding one more line is a small, bounded addition, shown on every run unless `--silent` | No existing test asserts banner content (stderr-only, `eprintln!`); would need a new subprocess-capture test |

**Recommendation: the run banner.** BOUND-01 (the payload-blindness limit) is not Windows-specific — `nono-proxy` runs on every platform — so tying the one pointer to a Windows-only command would make it invisible on Linux/macOS despite the boundary claim being platform-general. The banner is the one surface guaranteed to render on every `nono run`/`nono shell` invocation on every platform. Tradeoff: it currently has no test coverage, so the plan must add one (a subprocess or unit test asserting the new line's exact text is present) rather than relying on "already tested" as CONTEXT's discretion note hoped. Note also `output.rs:1` carries `#![cfg_attr(target_os = "windows", allow(dead_code))]` — this lint suppression exists for OTHER functions in the file (not `print_banner`, which is called unconditionally per the grep above); it does not indicate `print_banner` itself is dead on Windows, but the plan should be aware the file has some Windows-conditional dead code already and should confirm the new line compiles clean on both `cross clippy` targets.

### Docs mechanics (VERIFIED)

- `docs/docs.json` — "Platform Internals" group, `pages` array starting at line 66; `"cli/internals/security-model"` is the entry at **line 71** (matches CONTEXT exactly). The new page's nav entry should be added to this same group's `pages` array (e.g. immediately after `"cli/internals/security-model"`), giving it the slug `cli/internals/security-boundary`.
- `docs/cli/internals/security-model.mdx` is **419 lines** (matches CONTEXT). The "Enforcement Layers" table is at line **353** (a Platform/Mechanism/What-It-Restricts table with exactly two rows: Linux, macOS — genuinely zero Windows content, confirming D-03's premise). The unqualified "Summary" section starts at line **411**. Frontmatter convention: `---\ntitle: ...\ndescription: ...\n---` (no other frontmatter fields).
- `docs/cli/development/windows-security-model.mdx` is **220 lines** (matches CONTEXT), headings: Security Bar, Model Overview, Selected Primitives, Execution Semantics, Sprint 3 Implementation Boundary, Windows Supervised Boundary, Windows State and Trust Storage, Windows Packaging Contract, Design Rules.
- `.gitignore:19` — `docs/cli/development/` is indeed gitignored, and `git ls-files` confirms `windows-security-model.mdx` is nonetheless tracked (was force-added historically). [VERIFIED] Any edit to this file needs `git add -f docs/cli/development/windows-security-model.mdx` or the commit step will silently exclude it (plain `git add .` exits with the file untouched, and a chained `&& git commit` on an otherwise-empty stage can behave unexpectedly — confirm the file shows in `git status`/`git diff --cached` before committing).
- CI docs check (`.github/workflows/ci.yml`, `docs-checks` job, ~line 717): only runs when files under `docs/` (or a few doc-adjacent paths) change. It (1) rejects non-canonical absolute links in `docs/cli/**` that don't start with `/cli/` or `/assets/`, and (2) verifies every page listed in `docs/docs.json`'s `navigation.groups[].pages[]` array actually exists at `docs/<page>.mdx` — so the new nav entry and the new file must land in the **same commit/PR**, or CI fails on the nav-entry-without-file gap. [VERIFIED — read the workflow step]

## Don't Hand-Roll

| Problem | Don't Build | Use Instead | Why |
|---------|-------------|-------------|-----|
| Discovery-based source scanning | A new from-scratch AST parser or a `regex`-based scanner | The `receipt_content_free_scan.rs` line-by-line/brace-counting idiom (no `regex`, no `include_str!`) | Already exists, already proven against this exact class of "prove a claim about source shape" problem, and matches the project's established no-`regex` house convention for these tests |
| Perturbation proofs that mutate real files | A test harness that edits a real `.rs` file, runs `cargo test`, then reverts via `git checkout` | An in-memory synthetic source **string** fed through the same parsing function, as `receipt_content_free_scan.rs` does | Faster, cannot leave the tree dirty on a panic mid-test, and is the pattern this repo already uses for exactly this purpose |
| Learning a process's parent PID on Windows | A hand-rolled `NtQueryInformationProcess` FFI wrapper from scratch | Either the existing `CreateToolhelp32Snapshot` pattern already used elsewhere in this tree for process enumeration (check `daemon_handle_baseline.rs` and sibling spike sources under `.claude/skills/spike-findings-nono/sources/`), or (simpler) a test-only env var the harness itself controls | Avoids introducing new unsafe FFI surface for a one-shot research probe when a harness-controlled value is sufficient and auditable |

**Key insight:** every mechanism this phase needs (discovery scanning, perturbation proofs, cross-security-context process spawning) already has a working, reviewed precedent somewhere in this tree. The risk in this phase is not "no pattern exists" — it's picking the wrong existing pattern (e.g. writing a brand-new scan idiom when one exists) or over-claiming what a scan property can prove (the D-15 gap above).

## Common Pitfalls

### Pitfall 1: Asserting the PPL/MIC outcome instead of measuring it
**What goes wrong:** Writing "a Low-IL child cannot open a Medium-IL supervisor for write access" as a documented fact, sourced from general Windows MIC knowledge rather than a live measurement in THIS tree, under THIS arm's actual token construction.
**Why it happens:** The claim is true in the general Windows security model, so it "feels" verified. CONTEXT calls this out explicitly as "exactly the honesty gap CINT-02 exists to prevent."
**How to avoid:** D-08's probe must actually run and its `GetLastError()` values recorded verbatim in the ADR, even if they confirm the expected outcome.
**Warning signs:** An ADR-119 PPL section with no concrete `GetLastError()` value, PID, or arm name cited.

### Pitfall 2: Probing under the wrong containment arm
**What goes wrong:** Running the D-08 probe under `WriteRestricted` (the plain `nono run` default) and concluding something about MIC, when `WriteRestricted` children stay at Medium IL and the actual write-deny mechanism there is the restricted-SID DACL check, not MIC `NO_WRITE_UP`.
**Why it happens:** `WriteRestricted` is the easiest arm to reach (no broker, no PTY) and its name sounds MIC-adjacent.
**How to avoid:** Use `BrokerLaunchNoPty` (Low-IL child, Medium-IL supervisor) — see the arm-selection table above — and say explicitly in the ADR which arm was measured, since the answer may differ for `WriteRestricted` (a separate, also-worth-recording data point, but not the PPL/MIC question).
**Warning signs:** The ADR's PPL section doesn't name a `WindowsTokenArm` variant.

### Pitfall 3: A body-touching discovery test that quietly becomes a by-name list
**What goes wrong:** Implementing D-15 as `assert_eq!(found_functions, vec!["resolve_capture_request_body", "relay_response_with_capture"])` — technically "discovered" via a scan, but the assertion itself is name-keyed, so a differently-named future function doing the same thing passes silently if it happens to also appear in the hardcoded list, or the list has to be manually kept in sync forever (a distinct failure from the P115/P117 lesson but same shape).
**How to avoid:** Assert against the **property** (calls `serde_json::from_slice`/`to_vec` on body-shaped bytes outside `#[cfg(test)]`), and let the perturbation test prove the property — not the name list — is what's being checked. The allow-list in the test should be a list of **line numbers/call-site identities the scan discovered**, compared for an unexpected NEW entry, not a list the scan was told to look for.
**Warning signs:** The test file imports or hardcodes a function-name string anywhere in its assertion logic (a doc-comment citing the current names for readability is fine; an `assert!(name == "resolve_capture_request_body")` is not).

### Pitfall 4: Treating `output.rs`'s Windows dead-code allow as evidence the banner is Windows-only
**What goes wrong:** Seeing `#![cfg_attr(target_os = "windows", allow(dead_code))]` at the top of `output.rs` and concluding `print_banner` doesn't run on Windows, or is somehow gated.
**Why it happens:** The attribute is file-wide, but it exists because SOME functions in the file are conditionally unused on Windows — not `print_banner`, which is called unconditionally from `app_runtime.rs` on every platform.
**How to avoid:** Verified this session — `print_banner` is called from `run_command_with_banner_and_update` and `run_or_detach`, neither of which is platform-gated. Trust the call graph, not the file-level lint attribute.

### Pitfall 5: Quoting ADR-65's verdict from memory/paraphrase instead of the file
**What goes wrong:** Writing something like "ADR-65 said no to the minifilter" instead of the literal recommendation sentence.
**How to avoid:** The exact sentence to quote (verified, `.planning/architecture/adr-65-minifilter-go-no-go.md:123-124`): *"lean **No-go / Conditional-go** for a *near-term* production-driver milestone."* Phase 116 set the precedent of quoting literally for this exact ADR (per D-02); do the same here.

## Code Examples

### The D-15 discovery-test idiom (adapt, don't copy verbatim — different crate, different property)
```rust
// Source: crates/nono-cli/tests/receipt_content_free_scan.rs (read in full this session)
// Adapt for crates/nono-proxy/tests/<new>.rs:
// - read_reverse_source()/read_capture_source() via CARGO_MANIFEST_DIR + read_to_string
// - a parser that returns Vec<(function_name, line_no, "from_slice"|"to_vec")>
//   for every serde_json::from_slice/from_str/to_vec/to_string call found
//   outside #[cfg(test)] mod boundaries
// - positive test: today's real source yields exactly the 4 reverse.rs + 3 capture.rs sites
// - perturbation test: an in-memory synthetic string with an extra, differently-named
//   fn containing `serde_json::from_slice::<Value>(body)` must be flagged
// - converse test: a synthetic string with ONLY today's known-good call shapes passes
// - #[should_panic] guard: parser panics if it can't locate the file/scan boundary at all
```

### ADR-65's literal verdict text (quote exactly, per D-02)
```text
// Source: .planning/architecture/adr-65-minifilter-go-no-go.md:106-133 (§6)
Verdict scoring table: "No-go" (WFP+AppContainer suffices) = Lean Yes;
"Go" (production driver now) = Lean No; "Conditional-go" (gated) = Viable fallback.

Recommendation (verbatim, :123-124): "lean No-go / Conditional-go for a near-term
production-driver milestone."

File path note (verbatim, :150-152): "This ADR lives at
`.planning/architecture/adr-65-minifilter-go-no-go.md` per D-46-A2 precedent
(`.planning/architecture/` is the v2.6+ ADR location; `docs/architecture/` holds
Phase-32-and-earlier ADRs)."
```

### The `MinifilterAbsence` registry row (BOUND-02's code anchor, quote or paraphrase for the docs page)
```rust
// Source: crates/nono-cli/src/exec_strategy_windows/layer_registry.rs:1009-1021
LayerRegistryEntry {
    id: LayerId::MinifilterAbsence,
    name: "minifilter-absence",
    call_sites: &[],  // No call site: this layer does not exist in this tree (ADR-65/D-33)
    expectancy: &MINIFILTER_ABSENCE_EXPECTANCY,
    outcome: ContractOutcome::FailOpen {
        justification: "ADR-65: no minifilter exists; per-file read policy inside one \
                         directory is explicitly not claimed",
    },
    probe: ProbeKind::NotApplicable,
},
```

## State of the Art

### The six §4 techniques — what the fork already has (grounds each BOUND-03 ruling; all VERIFIED by grep this session unless marked)

| Technique | Current fork state | Grounding |
|-----------|---------------------|-----------|
| Windows Sandbox / Server Containers (HCS) | **Nothing.** Zero references to `HostComputeService`, HCS APIs, or Windows Sandbox integration anywhere in `crates/`. | Grep for `Windows Sandbox\|HCS\|HostComputeService\|Server Container` across `crates/` returned no files. |
| PPL / Restricted User Mode (for the supervisor's own protection) | **Nothing shipped.** No `PROTECTION_LEVEL`, no `SetProcessMitigationPolicy`, no self-DACL hardening. Every `OpenProcess` call in the tree is read-only (`PROCESS_QUERY_(LIMITED_)INFORMATION`) except one hook-runtime self-check (`hook_runtime_windows.rs:492`, `PROCESS_ALL_ACCESS` — unrelated to supervisor self-protection). D-08's live probe is needed to know whether MIC's implicit `NO_WRITE_UP` alone is sufficient. | Grep for `PROCESS_VM_WRITE\|SetThreadContext\|ProcessProtectionLevelInformation\|PROTECTION_LEVEL` returned zero hits; all `OpenProcess(` call sites individually read. |
| WFP ALE layers beyond connect-time | **Partially covered already.** `nono-wfp-service.rs` registers filters at `FWPM_LAYER_ALE_AUTH_CONNECT_V4/V6` (outbound admission) **and** `FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4/V6` (inbound admission) — so "connect-time-only" undersells today's coverage; both connect and accept admission are already kernel-filtered. What is genuinely absent: mid-flow layers (`FWPM_LAYER_STREAM*`, `FWPM_LAYER_ALE_FLOW_ESTABLISHED*`) that could re-evaluate or observe an already-admitted connection — zero references to `FWPM_LAYER_STREAM` or `FLOW_ESTABLISHED` anywhere in the tree. | `grep -n "FWPM_LAYER_ALE"` in `nono-wfp-service.rs` — 4 layer keys registered (`:1164-1179`), no STREAM/FLOW_ESTABLISHED layer anywhere. |
| ETW as an enforcement-adjacent escape-attempt signal | **A narrower instance already ships.** `tracing-etw = "0.2"` (Cargo.toml) is wired via `crates/nono-cli/src/telemetry/windows.rs` (Phase 84) to emit `SecurityEventLayer` events (denials) through ETW TraceLogging AND the classic Application Event Log — but this is a fixed set of security-event types, not general escape-attempt-pattern detection over arbitrary ETW providers (process/kernel/network telemetry). There is also a STILL-OPEN, previously-measured question about who can *read* these events: a prior session (`STATE.md`, 2026-08-16 entry) ran `wevtutil gl Application` live and found `INTERACTIVE` and `WRITE RESTRICTED` SIDs both carry `0x3` (read+write) access on the Application channel, with no mandatory-label section — meaning the readability assumption for a would-be lower-privilege reader is **not cleared**. This is independently tracked as `MANUAL_SECURITY_ASSUMPTIONS["etw-applog-child-readability"]` in `crates/nono-cli/tests/layer_registry_meta_test.rs:259-262`, cross-referenced into `proj/SPEC-windows-fail-direction-contract.md`. | `telemetry/windows.rs` read in full (lines 1-70+); `layer_registry_meta_test.rs:259-262` read; the `wevtutil` finding is a **prior-session STATE.md claim, not re-run this session** — mark UNVERIFIED-this-session, VERIFIED-historically. |
| AppContainer capability profiles as positive grants | **Deliberately not used.** `crates/nono/src/sandbox/windows.rs`'s AppContainer construction (`create_app_container_profile`, `derive_app_container_sid`, `OwnedAppContainerSid`) builds and derives package SIDs but never constructs a `SECURITY_CAPABILITIES` struct with an actual `Capabilities`/`CapabilityCount` array of positive-grant capability SIDs (e.g. `INTERNET_CLIENT`). Grep for `CapabilityCount\|Capabilities:\|SECURITY_CAPABILITIES\s*\{\|INTERNET_CLIENT\|SidAndAttributes` in `sandbox/windows.rs` returned zero hits. This matches the durable memory note "confined AppContainers have ZERO net caps" — the fork's model is deny-everything-then-allow-via-WFP-by-package-SID, not grant-specific-capabilities. | Grep across `crates/nono/src/sandbox/windows.rs`, zero hits for capability-array construction. |
| WDAC for exec gating | **Nothing.** Zero references to WDAC, Code Integrity policies, AppLocker, or WLDP anywhere in `crates/`. | Grep for `WDAC\|CodeIntegrity\|AppLocker\|SmartLocker\|WLDP` across `crates/` returned no files. |

### The default arm, for reference (SC4's "record the supervisor's own protection posture")

| Launch shape | `WindowsTokenArm` | Supervisor IL | Child IL | MIC boundary present? |
|---|---|---|---|---|
| `nono run` (no PTY, no low-IL-broker opt-in) | `WriteRestricted` | Medium | Medium | No (DACL/restricted-SID boundary instead) |
| `nono run` with low-IL-broker profile opt-in | `BrokerLaunchNoPty` | Medium | Low (via broker) | **Yes** — this is the D-08 probe's target arm |
| `nono shell` (PTY) | `BrokerLaunch` | Medium | Low (via broker) | Yes, but currently entangled with the D-10 rendering defect |

## Assumptions Log

| # | Claim | Section | Risk if Wrong |
|---|-------|---------|---------------|
| A1 | `PROCESS_SET_THREAD_CONTEXT`/`THREAD_SET_CONTEXT` and related constants resolve cleanly under the already-enabled `Win32_System_Threading` `windows-sys` feature without a `Cargo.toml` change | Standard Stack | Plan would need an extra Wave-0 task to add a feature flag; low severity, caught immediately by `cargo check` |
| A2 | A Low-IL → Medium-IL `OpenProcess`/`OpenThread` probe attempt genuinely requires no elevation on this host (general Windows behavior, not re-verified live this session) | D-08 probe design | If wrong, the probe would need to be deferred to an elevated session, directly contradicting D-08's "do not defer to CI" instruction — should be confirmed as the FIRST thing the probe task does |
| A3 | The `wevtutil gl Application` SDDL finding (INTERACTIVE/WRITE RESTRICTED both read+write) reported in `STATE.md`'s 2026-08-16 session entry still holds on this host today | ETW ruling (State of the Art table) | If the SDDL has changed (e.g. an MSI reinstall reset it), the ETW ruling's readability caveat could be stated more confidently than warranted; cheap to re-run (`wevtutil gl Application`) before finalizing the ADR |
| A4 | Which CLI flag/profile field sets `prefers_low_il_broker` (needed to reach `BrokerLaunchNoPty` for the D-08 probe) was not traced this session | D-08 probe design | Could cost the plan an extra investigation step; grep `prefers_low_il_broker` call sites in `launch.rs`/`execution_runtime.rs` first thing in the probe task |

## Open Questions

1. **Which exact flag/profile field flips `prefers_low_il_broker` to true?** — **RESOLVED.**
   Sources from profile field `windows_low_il_broker`
   (`crates/nono-cli/src/execution_runtime.rs:618-620`), read via a fail-safe `is_some_and` check
   so an absent profile yields `false` and the `WriteRestricted` arm, never a silent
   `BrokerLaunchNoPty` upgrade. `select_windows_token_arm`'s `BrokerLaunchNoPty` arm additionally
   requires `prefers_low_il_broker && has_session_sid`
   (`crates/nono-cli/src/exec_strategy_windows/launch.rs:1414`). The probe profile to use is
   `nono-ts-default` (`crates/nono-cli/data/policy.json:997-1014`), which sets the field. Verified
   live by the orchestrator during Plan 119-03 planning and independently re-confirmed by the
   plan-checker.

2. **Does the D-15 discovery test belong in `crates/nono-proxy/tests/` as a brand-new file, or
   should it extend `spiffe_integration.rs`?** — **RESOLVED:** new file, per Plan 119-01:
   `crates/nono-proxy/tests/payload_surface_scan.rs` (package `nono-sandbox-proxy`), matching the
   `nono-cli/tests/` convention of one file per discovery concern.

3. **Is the D-10 shell-rendering defect's blast radius (D-12) "every Windows broker-path user" or
   "this host only"?** — **PARTIALLY RESOLVED ONLY.** Plan 119-03 splits this into two distinct
   axes: workload-generality (does the defect reproduce with a minimal `cmd.exe`/`powershell`
   target, not just a heavyweight TUI client, on this host) and host-generality (does it reproduce
   on a second, independent Windows machine). The workload-generality axis is answered by Plan
   119-03's Task 1. **The host-generality axis remains genuinely open** — no second Windows
   machine was confirmed available this session — and is handled by an explicit caveat requirement
   in Plan 119-03 (Task 1 must record "host-generality UNCONFIRMED — no second Windows machine
   available this session" rather than inferring a universal-or-this-host-only claim from
   single-host workload variation alone). Do not treat Q3 as fully resolved; the honest outcome for
   the host-generality sub-question may remain "unconfirmed," and that is the correct deliverable,
   not a gap to be papered over.

## Environment Availability

| Dependency | Required By | Available | Version | Fallback |
|------------|------------|-----------|---------|----------|
| `windows-sys` 0.59 with `Win32_System_Threading`/`Win32_Security` features | D-08 probe (`OpenProcess`/`OpenThread`/`SetThreadContext` constants) | ✓ | 0.59 (already a workspace dependency) | — |
| Non-elevated Windows 11 dev session | D-08 probe | ✓ (this IS the required condition per D-08 — non-elevated is the realistic scenario, not a limitation) | — | — |
| `cargo` (no `make` on this host) | All test/build steps | ✓ | — | Use `cargo build`/`cargo test -p <pkg>` directly, never `make` |
| `cross` (Docker) + `cargo-zigbuild` (zig) | Mandatory cross-target clippy gates, IF this phase touches any `#[cfg(target_os = "linux")]`/`#[cfg(target_os = "macos")]`/`#[cfg(any(...))]` code | Not verified this session (no cfg-gated Unix code is anticipated by this phase's plan — D-15's test and D-08's probe are Windows/cross-platform-neutral respectively) | — | If the plan ends up touching Unix cfg-gated code (unlikely), both gates are still MUST per CLAUDE.md |
| Second Windows machine / clean VM | D-12's blast-radius determination for the carried shell defect | Not confirmed available this session | — | If unavailable, D-11's "provably not reachable from this host" branch may be the honest outcome for the blast-radius sub-question specifically, recorded as such |

**Missing dependencies with no fallback:** none identified that block this phase's core requirements (BOUND-01/02/03). The clean-host check for D-12 has no confirmed fallback if a second machine is genuinely unavailable — record the limitation rather than skip D-12 silently.

**Missing dependencies with fallback:** none beyond the above.

## Validation Architecture

### Test Framework
| Property | Value |
|----------|-------|
| Framework | Rust's built-in test runner (`cargo test`), workspace-standard; no separate framework config file |
| Config file | none — see Wave 0 note below for the one new test file needed |
| Quick run command | `cargo test -p nono-sandbox-proxy --test <new_discovery_test_file>` (D-15); a standalone probe binary run manually for D-08 (not a `cargo test` assertion — it is a one-shot measurement recorded in prose, per D-08's own framing: "this is the only one of the six §4 items that is a fact about today's system") |
| Full suite command | `cargo test --workspace` (honestly non-green baseline exists — see CI-state notes in STATE.md; do not treat pre-existing failures as this phase's regressions) |

### Phase Requirements → Test Map
| Req ID | Behavior | Test Type | Automated Command | File Exists? |
|--------|----------|-----------|-------------------|-------------|
| BOUND-01 (D-09/D-15) | The per-path payload claim (CONNECT payload-blind; reverse-proxy JSON-declared-field rewrite only) stays true as the proxy crate evolves | discovery unit/integration test + perturbation proof | `cargo test -p nono-sandbox-proxy --test <new>` | ❌ Wave 0 — new file needed |
| BOUND-02 | Filesystem guarantee names per-file read policy as not enforced, ADR-65-cited | **no new test** — reuses existing anchor | `cargo test -p nono-sandbox-cli --test layer_registry_meta_test -- minifilter_absence_classifies_not_applicable_never_unconfirmed` (already exists, already green) | ✅ pre-existing |
| BOUND-03 | Six rulings, each verdict+reasoning+reversal-trigger | prose only, D-14 explicitly excludes code pinning | manual review (`/gsd:code-review` covers the ADR's grounding-fact citations, not a runtime assertion) | N/A by design |
| D-04 (the one product pointer) | The boundary-doc pointer string is present in the run banner | new unit or subprocess-capture test asserting the added line's exact text | new test in `output.rs`'s own `#[cfg(test)]` module or a `nono-cli/tests/` subprocess test | ❌ Wave 0 — new test needed |
| D-08 (PPL probe) | Supervisor's actual `OpenProcess`/`OpenThread` access outcome under the `BrokerLaunchNoPty` arm, recorded verbatim | one-shot live measurement, not a repeatable green/red test (the ADR records the OUTCOME, not a pass/fail gate) | manual: build a small probe binary/example, run it once under the correct arm, capture `GetLastError()` values | ❌ Wave 0 — new probe binary or `examples/` entry needed |
| D-10 (carried defect) | Root-caused via time-boxed diagnosis, then branched | manual diagnosis, evidence-based cutoff (D-11) | N/A — diagnostic work, not a test-writing task; if the branch lands on "fix it," a regression test for the fix belongs to that fix, sized once root cause is known | N/A until root cause known |

### Sampling Rate
- **Per task commit:** the D-15 test (`cargo test -p nono-sandbox-proxy --test <new>`), run non-negotiably before that task's commit (it is the BLOCKING discovery test per D-15).
- **Per wave merge:** full `nono-sandbox-proxy` and `nono-sandbox-cli` test suites (`cargo test -p nono-sandbox-proxy`, `cargo test -p nono-sandbox-cli`), both asserting a non-zero test count (house rule — a wrong `-p` selector silently passes with 0 tests).
- **Phase gate:** `cargo test --workspace` (honest baseline comparison against pre-existing failures, not a green requirement) + mandatory cross-target clippy gates IF any cfg-gated Unix file was touched (not anticipated, but confirm before closing) + docs CI check will run automatically on the PR/push touching `docs/**`.

### Wave 0 Gaps
- [ ] `crates/nono-proxy/tests/<new file>.rs` — the D-15 discovery test + perturbation proof (BLOCKING per D-15).
- [ ] A new test asserting the D-04 banner pointer's exact text (either `output.rs`'s own `#[cfg(test)]` module, or a `nono-cli/tests/` subprocess-capture test).
- [ ] A small probe binary/example for D-08 (e.g. `crates/nono-cli/examples/ppl_supervisor_probe.rs`, following the existing `examples/spike_wfp_appcontainer.rs` precedent) — not a `cargo test`, but needed to produce the measured outcome the ADR records.
- [ ] Framework install: none — `cargo test` is already fully set up for both crates involved.

## Security Domain

### Applicable ASVS Categories

| ASVS Category | Applies | Standard Control |
|---------------|---------|-----------------|
| V2 Authentication | No | Out of scope — this phase is documentation + one discovery test + one probe, not an auth surface |
| V3 Session Management | No | — |
| V4 Access Control | Yes | D-08's probe IS an access-control verification exercise (MIC/DACL boundary between supervisor and contained child) — the standard control is the OS's own Mandatory Integrity Control + DACL, not a custom mechanism; this phase measures and documents it, does not build a new one |
| V5 Input Validation | No (indirectly relevant) | The D-15 test's scanned property (`serde_json::from_slice`) is itself an existing, already-fallible-safe JSON parse (`serde_json` returns `Result`, never panics on malformed input) — no new parsing surface introduced |
| V6 Cryptography | No | No cryptographic code touched by this phase |

### Known Threat Patterns for this stack

| Pattern | STRIDE | Standard Mitigation |
|---------|--------|---------------------|
| Contained child escalates to tamper with its own supervisor (process/thread handle abuse) | Elevation of Privilege | OS-native Mandatory Integrity Control (`NO_WRITE_UP`) — D-08 measures whether this alone is sufficient for THIS fork's arms; no new mitigation is being built in this phase, only documented |
| A documentation page over-claims a security guarantee it does not actually provide (the core failure class this entire phase exists to close) | Spoofing (of a security claim, not an identity) | D-09's per-path claim splitting + D-15's discovery test are the mitigation — the claim is pinned to code so it cannot silently drift back to an over-claim |
| A discovery test's property is too narrow and a new body-touching mechanism slips past it undetected | Tampering (of the payload-blindness guarantee, silently) | Documented gap (see D-15 section above) + the ADR's reversal-trigger language calls this out explicitly as a condition that reopens the ruling |

**Code-review guidance:** `/gsd:code-review` should specifically check (1) that the D-15 perturbation test actually fails without the scanner logic (i.e., temporarily stub the scanner to always return empty and confirm the perturbation test THEN fails for the right reason — a meta-perturbation-proof), (2) that the D-08 probe's recorded outcome in the ADR matches the actual `GetLastError()` values from a real run transcript (not a plausible-sounding reconstruction), and (3) that the docs page's payload-claim wording matches D-09's per-path split exactly, not the flatter REQUIREMENTS.md BOUND-01 wording (which is deliberately superseded by the more precise CONTEXT decision).

## Sources

### Primary (HIGH confidence — all VERIFIED by direct grep/read this session)
- `crates/nono-proxy/src/reverse.rs`, `crates/nono-proxy/src/capture.rs` — full body-touching call-site enumeration
- `crates/nono-cli/src/exec_strategy_windows/launch.rs` — `WindowsTokenArm` enum and selection cascade
- `crates/nono-cli/src/exec_strategy_windows/layer_registry.rs`, `crates/nono-cli/src/agent_daemon/launch.rs` — BOUND-02 anchor
- `crates/nono/src/receipt.rs`, `crates/nono/src/attestation.rs` — core-side ADR-65 citations
- `crates/nono-cli/tests/receipt_content_free_scan.rs`, `layer_registry_meta_test.rs`, `layer_registry_selfcheck.rs` — discovery/perturbation idiom
- `crates/nono-cli/tests/daemon_handle_baseline.rs` — cross-security-context `OpenProcess` test pattern
- `.planning/architecture/adr-65-minifilter-go-no-go.md` §6 — literal verdict text
- `docs/docs.json`, `docs/cli/internals/security-model.mdx`, `docs/cli/development/windows-security-model.mdx`, `.gitignore` — docs mechanics
- `.github/workflows/ci.yml` (`docs-checks` job) — docs CI gate behavior
- `crates/nono-cli/src/output.rs`, `crates/nono-cli/src/app_runtime.rs`, `crates/nono-cli/src/receipt_commands.rs` — D-04 candidate surfaces
- `.planning/CONTEXT.md` (119), `.planning/REQUIREMENTS.md`, `.planning/ROADMAP.md`, `.planning/STATE.md` — phase scope and history

### Secondary (MEDIUM confidence)
- `STATE.md`'s 2026-08-16 session entry reporting the live `wevtutil gl Application` SDDL finding — reported as measured in a prior session, not re-run this session (A3 in Assumptions Log)

### Tertiary (LOW confidence / flagged for validation)
- A2 (elevation requirement for the D-08 probe) — standard Windows behavior, not exercised live this session
- A4 (the `prefers_low_il_broker` caller wiring) — not traced this session

## Metadata

**Confidence breakdown:**
- Standard stack: HIGH — no new dependencies; existing feature flags confirmed present by reading both `Cargo.toml` files
- Architecture (D-15 discovery-test design): MEDIUM — the ground-truth call sites are HIGH confidence (grepped), but the class-defining property has a disclosed, real gap (see D-15 section) rather than being a fully general solution
- Architecture (D-08 probe design): MEDIUM — the procedure is grounded in real code (arm selection, existing OpenProcess patterns), but the measured OUTCOME is entirely unverified (that is the point of D-08 — this research documents HOW to measure, not the answer)
- Pitfalls: HIGH — all five pitfalls are grounded in specific, cited code facts from this session, not generic advice
- Docs mechanics: HIGH — all line numbers, nav structure, and CI gate behavior directly read this session

**Research date:** 2026-09-07
**Valid until:** ~14 days (line numbers in actively-developed files will drift faster than the 30-day default; the underlying architectural facts — arm names, ADR-65 verdict, absence of PPL/WDAC/HCS code — are stable for the life of this milestone)
