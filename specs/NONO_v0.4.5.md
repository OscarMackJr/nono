# Nono v0.4.5 — Injection on Loopback Service Routes

Version: 0.4.5
Status: **Ratified 2026-12-03** (intent date 2026-10-22) via `DECISION_agent-key-service-scope.md` Revision 3, with a recorded "no change" to `POPEYE_v0.4.2.md` and `POPEYE_v0.4.4.md`. See the Ratification Record at the end. The program lead ratified Liam amendment v0.4.2 on 2026-10-22 "together with the `NONO_v0.4.2` §2–§3 revision", but that revision was never written down. This document is that revision, written afterwards. Decisions: `docs/agent-context/CONTEXT_DECISIONS.md` §2j–§2m.
Repository: nono (fork `OscarMackJr/nono`; place beside `NONO_v0.4.4.md`).
Amends:
- `NONO_v0.4.2.md` §3, last paragraph (the "CONNECT host" matching rule);
- `NONO_v0.4.4.md` §3, third bullet ("matching is on the exact CONNECT host").

Adds REQ-END-32 to -41. All other parts of v0.4.1 to v0.4.4 stand. In particular, the injection rule (`NONO_v0.4.2` §2), the permitted services (`NONO_v0.4.4` §3), the other fail-secure profile checks, and `AgentSessionRecord` (`NONO_v0.4.3` §5, `NONO_v0.4.4` §4) do not change.
Audience: nono maintainer; Liam implementer; popeye owner (no change expected).
Sources: `liam/specs/LIAM_AMENDMENT_v0.4.2_service-url-transport.md` §1, §2, §6 (C1–C4) and §8 (O-A to O-D); `NONO_v0.4.3.md` §5 (`proxy_port`). Facts that appear only in nono's unratified implementation notes are listed in §8 as open items. They are not normative text.

---

## 1. Why

`NONO_v0.4.2` §3 and `NONO_v0.4.4` §3 assume nono-proxy injects the agent key into requests the child sends through an HTTP CONNECT tunnel. nono-proxy doesn't terminate TLS. Inside a CONNECT tunnel it sees only ciphertext and can't add a header, so the ratified rule can't be built as written (Liam amendment v0.4.2 §1).

nono Phase 126.1 gives each `inject_on` service a local reverse-proxy route instead. The child sends plain HTTP to loopback, and nono-proxy injects the key and opens TLS to the real service. Liam amendment v0.4.2, ratified 2026-10-22, is built on this mechanism. This amendment brings the nono specs into line with it.

The alternative is a TLS-intercepting proxy with a locally trusted CA. That puts the same plaintext inside nono and adds a machine-trusted interception CA, so it is rejected (Liam amendment v0.4.2 §4).

---

## 2. The Rule (replaces the matching rule of `NONO_v0.4.2` §3 and `NONO_v0.4.4` §3)

For agent sessions, nono-proxy injects the session agent key **only on its loopback service routes**, one route per service in `inject_on`. It never injects inside a CONNECT tunnel.

1. **Route.** Each `inject_on` service is served at `http://127.0.0.1:<proxy_port>/svc/<service_id>`. Here `<service_id>` is the service's `ServiceId` in its lowercase serialized form (`NONO_v0.4.3` §5, `NONO_v0.4.4` §4), for example `/svc/hometown` and `/svc/olive`. One nono function derives the route. Route registration and the child-environment builder both use it (C3).
2. **Child environment.** The child receives one `NONO_SERVICE_<SVC>_URL` per `inject_on` service, for example `NONO_SERVICE_HOMETOWN_URL` and `NONO_SERVICE_OLIVE_URL`. The value is exactly `http://127.0.0.1:<proxy_port>/svc/<service_id>`: `http` scheme, the IPv4 literal (never `localhost` or `::1`), no userinfo, no query (C1). `<proxy_port>` equals `AgentSessionRecord.proxy_port` (C2). `<SVC>` is `<service_id>` in ASCII upper case. A `ServiceId`'s serialized form is a single word of lowercase ASCII letters and digits, with no `-`, so the variable name and the route always agree (O-5, `CONTEXT_DECISIONS.md` §2l).
3. **Services outside `inject_on`** get no `NONO_SERVICE_*` variable (O-D). This includes `gateway`. Every agent profile declares the gateway FQDN in `[agent.services]`, and the supervisor derives the popeye exchange URL from it. The child still gets no gateway URL unless `gateway` is in `inject_on`.
4. **Inherited variables are scrubbed.** Before the child starts, nono removes every inherited `NONO_SERVICE_*`, `NONO_RECEIPT_PATH` and `NONO_AGENT_RECORD_PATH` (O-D), so the child cannot be handed a forged service URL or record path.
5. **Upstream leg.** On a route request, nono-proxy attaches the agent key and opens TLS to the service's FQDN from `[agent.services]` (Liam amendment v0.4.2 §1). The upstream request uses that FQDN as its TLS SNI and its `Host` header, never `127.0.0.1:<proxy_port>`, and is forwarded with the `/svc/<service_id>` prefix removed from the path. Popeye's ingress routes by host, so a wrong `Host` fails closed (popeye owner, P-2, 2026-12-02; `CONTEXT_DECISIONS.md` §2k). The upstream leg verifies the certificate chain to a root in the platform trust store or the bundled Mozilla root set, and verifies the certificate against the service FQDN (RFC 6125 rules; no IP-address match). v0.4.5 has no pinning and no per-service CA (O-3, `CONTEXT_DECISIONS.md` §2l; consequence in §4).
6. **The child sends no credential.** The child does not send `Authorization` on the route; nono-proxy attaches the agent key (Liam amendment v0.4.2 §2 item 6; program lead decision 2026-12-02, `CONTEXT_DECISIONS.md` §2j).
7. **Only the confined child may use a route.** nono-proxy serves a session's routes only to that session's own confined process tree. A connection from any other process is refused, gets no agent key, and is audited. This requirement doesn't depend on anything the child sends. Program lead decision 2026-12-02, `CONTEXT_DECISIONS.md` §2j.
   - **Mechanism** (O-1, `CONTEXT_DECISIONS.md` §2l). For each connection to a route, nono-proxy identifies the process that owns the client socket and serves the request only if that process is in the session's job object. If any step fails, the request is refused. On session routes this check **replaces** the session-token check; it doesn't sit beside it. Non-session routes keep the session-token check.
   - **Refusal.** A refused caller gets `403 Forbidden` with an empty body. The refusal happens before the request body is read, before any upstream connection and before any credential lookup. It is audited in its own category, distinct from an authentication failure, and the event carries no path, query or headers (item 9).
   - **Scope.** "The session's own confined process tree" is every process in the session's job object, including the agent's descendants. Processes that the child starts through a broker service run outside the job and are refused. An unsandboxed process running as the same user that can tamper with the child is outside this requirement (§4).
8. **CONNECT to an injected FQDN is refused** in agent sessions. Refusal is host-normalized and applies to `inject_on` FQDNs only. Other hosts follow the profile's network allowlist unchanged, so a profile that allows no other host gets no CONNECT at all (O-D). A refused CONNECT, or an absolute-form forward-HTTP request to an injected FQDN, gets `403 Forbidden` with an empty body and is audited. A host that can't be normalized is refused the same way (O-2, `CONTEXT_DECISIONS.md` §2l).
9. **Logging (C4).** nono-proxy never logs request or response bodies, non-structural headers, query strings, or paths beyond the route prefix.
10. **Unknown routes.** A request to `/svc/<id>` where `<id>` isn't a service in `inject_on` is not forwarded. nono-proxy closes the connection without a response and audits the refusal (O-2, `CONTEXT_DECISIONS.md` §2l).

The other fail-secure checks of `NONO_v0.4.2` §3, as extended by `NONO_v0.4.4` §3, are unchanged: each named service must have an `[agent.services]` entry, and each service FQDN must be on the network allowlist. On the allowlist, the FQDN is now the route's upstream destination (item 5) and the host that item 8 refuses, not a CONNECT host to match for injection.

Three fail-secure profile checks are added for agent sessions. A profile that fails one is refused at validation (O-2, O-4, `CONTEXT_DECISIONS.md` §2l):

- a profile route whose prefix is `svc`;
- an IP-literal entry on the network allowlist;
- a wildcard allowlist entry whose zone covers an `inject_on` FQDN, compared by DNS labels, not as a string suffix. For example, `*.example.com` is refused when `hometown.example.com` is injected.

---

## 3. Forward-Proxy Variables

Agent sessions keep setting the forward-proxy variables recorded in Liam amendment v0.4.2 O-A: `HTTPS_PROXY`/`HTTP_PROXY` and their lowercase forms, `NODE_USE_ENV_PROXY`, `NONO_PROXY_TOKEN`, `NONO_NO_PROXY` and `NO_PROXY`. The proxy variables carry a session token. This amendment doesn't change them. A child that uses only the service routes, as Liam does, needs none of them. Extending the §2 item 7 caller check to the CONNECT and forward paths, which would retire `NONO_PROXY_TOKEN` for agent sessions, is deferred to a later version (O-1, `CONTEXT_DECISIONS.md` §2l).

---

## 4. Trust and Exposure

- **Loopback plaintext.** On the loopback hop, request bodies are plaintext to nono-proxy. nono-proxy is already the trusted holder of the agent key, and item 9 (C4) forbids logging that content (Liam amendment v0.4.2 §2, trust note).
- **Exposure statement unchanged.** The key reaches the same services as under `NONO_v0.4.4` §5. Only the delivery mechanism changes.
- **Cross-project invariants.** No change. Item 8 is consistent with invariant 5 (no content in governed stores) and doesn't alter it.
- **Local callers.** Under the ratified CONNECT design the proxy required the session token, carried as userinfo in `HTTPS_PROXY` (Liam amendment v0.4.2 O-A). That token is a value in the child's environment, so any process holding it passed. Item 7 replaces it on the routes with a check of the caller's job membership, which needs no child credential.
- **Same-user processes.** An unsandboxed process running as the same user can tamper with the child: duplicate its handles, inject into it, or relay through it. No caller check defends against that, and REQ-END-38 doesn't cover it. nono already treats such a process as the user.
- **Upstream trust.** The upstream leg trusts roots installed in the platform trust store, not only the Mozilla set (item 5). A TLS-inspecting device whose root is installed on the machine therefore sees the agent key. The OS store is kept because program services on internal names use private CAs.
- **Residuals accepted** (program lead, `CONTEXT_DECISIONS.md` §2l):
  - **SNI fronting by exact alias.** A distinct exact name on the allowlist that fronts the same service as an injected FQDN reaches it through a blind CONNECT tunnel, without the agent key and without attribution to the route. nono can't detect this without DNS resolution at launch. IP literals and covering wildcards, which nono can detect, are refused instead (§2, profile checks).
  - **PID reuse.** Between reading the connection table and checking the job, a PID can be reused. nono re-reads the table row after opening the process, which narrows the window to microseconds. A false accept also needs a socket that outlives its process.

---

## 5. What Does Not Change

Minting, the task binding, fail-secure rules on mint failure, no fallback to the user key, no silent re-mint, revocation at session end, receipts and records, and the detection contract are all unchanged from `NONO_v0.4.1` to `NONO_v0.4.4`. nono stays semantics-blind.

---

## 6. Popeye

No change to `POPEYE_v0.4.2` or `POPEYE_v0.4.4` is proposed. Popeye sees the agent key and its binding as before (Liam amendment v0.4.2: "popeye owner (no change expected)"). The change-control clauses of `NONO_v0.4.2` and `NONO_v0.4.4` require a matching popeye change, so the popeye owner must confirm "no change" at ratification.

On 2026-12-02 the popeye owner answered the brief's P-1 to P-5 with "no change to `POPEYE_v0.4.2` or `POPEYE_v0.4.4`" (`CONTEXT_DECISIONS.md` §2k). The answer added the upstream-leg rule in §2 item 5. The confirmation is recorded in this document's Ratification Record.

---

## 7. Requirements

| REQ | Requirement | TC | Test criteria | Method |
|---|---|---|---|---|
| REQ-END-32 | Each `inject_on` service gets exactly one `NONO_SERVICE_<SVC>_URL` of the form `http://127.0.0.1:<port>/svc/<service_id>`; no other `NONO_SERVICE_*` exists (C1, O-D) | TC-END-32 | Child-environment capture asserts the exact form for each service, and absence for a service not in `inject_on` | CI |
| REQ-END-33 | The port in every `NONO_SERVICE_*_URL` equals `AgentSessionRecord.proxy_port` (C2) | TC-END-33 | Test ties the env-var port to the written agent record | CI |
| REQ-END-34 | Route registration and the environment builder derive `/svc/<service_id>` from one function (C3) | TC-END-34 | Test asserts both use the same derivation for every `ServiceId` | CI |
| REQ-END-35 | nono-proxy logs no bodies, non-structural headers, query strings or path suffixes (C4) | TC-END-35 | Tracing audit plus sentinel test (path suffix, query, body) finds no sentinel in any log | CI |
| REQ-END-36 | An agent session's CONNECT to an `inject_on` FQDN is refused, in every host spelling; CONNECT to other allowlisted hosts is unaffected (O-D) | TC-END-36 | Refusal for each injected FQDN spelling, for CONNECT and absolute-form forward HTTP: `403` with an empty body and an audit event; an allowlisted, non-injected host still tunnels | CI |
| REQ-END-37 | Inherited `NONO_SERVICE_*`, `NONO_RECEIPT_PATH` and `NONO_AGENT_RECORD_PATH` never reach the child (O-D) | TC-END-37 | Launch with forged values in the parent environment; child capture shows only nono's values | CI |
| REQ-END-38 | A session's routes serve only that session's confined process tree; a connection from any other process is refused, gets no agent key and is audited (§2 item 7) | TC-END-38 | During a live session, a process outside the session's confinement sends a request to each route: the upstream stub receives nothing, no request carries the agent key, and each refused caller gets `403` with an empty body, and an audit event in the caller-refusal category records the refusal. The confined child's requests in the same session succeed. Runs unelevated on the Windows CI runner | CI |
| REQ-END-39 | A route's upstream request carries the service FQDN as TLS SNI and as `Host`, and its path has the `/svc/<service_id>` prefix removed (§2 item 5) | TC-END-39 | For each `inject_on` service, the upstream stub sees the declared FQDN in SNI and `Host` and the path without the route prefix; no upstream request carries `127.0.0.1` in `Host` | CI |
| REQ-END-40 | A request to `/svc/<id>` for an `<id>` not in `inject_on` is not forwarded; the connection is closed without a response, and the refusal is audited (§2 item 10) | TC-END-40 | Request to an unregistered `/svc/<id>`: the client gets no response bytes, every upstream stub receives nothing, and an audit event records the refusal | CI |
| REQ-END-41 | An agent-session profile is refused at validation if it declares a route with prefix `svc`, an IP-literal allowlist entry, or a wildcard allowlist entry whose zone covers an `inject_on` FQDN (§2, profile checks) | TC-END-41 | One profile per case is refused with a distinct error; a wildcard for an unrelated zone and exact entries are accepted | CI |

REQ-END-08 and REQ-END-14 keep their wording. Their stub captures are now taken on the route's upstream leg.

---

## 8. Open Items

O-1 to O-5 were answered by the nono maintainer on 2026-12-02 (fiskroad issue #17, at nono `0025d266`) and decided by the program lead the same day (`CONTEXT_DECISIONS.md` §2l). They are resolved in the text above.

- **O-1. Route access mechanism. Resolved:** the job-object caller check in §2 item 7, which replaces the session-token check on session routes. `403` plus its own audit category for a refused caller. Same-user processes that can tamper with the child are outside REQ-END-38 (§4). Extending the check to CONNECT and forward paths is deferred (§3). **Not yet implemented:** at `0025d266` a route still requires `Authorization: Bearer <NONO_PROXY_TOKEN>`, so a real Liam session that sends no credential gets `401`. Until the check is built, Liam real-session runs stay blocked (in addition to nono O7). The check needs no admin rights, no WFP and no O7.
- **O-2. Refusal responses. Resolved:** §2 items 8 and 10 and the profile check for a `svc` route prefix (REQ-END-36, -40, -41). The audit of an unknown-route close and the `svc` prefix refusal are not yet implemented.
- **O-3. Upstream TLS verification. Resolved:** §2 item 5 and §4 "Upstream trust". At `0025d266` the code sets SNI and `Host` to the FQDN and removes the route prefix; no test pins SNI or `Host` yet (TC-END-39).
- **O-4. SNI fronting. Resolved:** the exact-alias residual is accepted and stated in §4. IP-literal and covering-wildcard allowlist entries are refused (§2 profile checks, REQ-END-41; not yet implemented).
- **O-5. `<SVC>` spelling. Resolved:** §2 item 2. Separately, `ServiceId` at `0025d266` implements `gateway`, `hometown` and `olive` only, while ratified `NONO_v0.4.4` §3 permits `sitcip` and `nexus` too. That is a v0.4.4 implementation gap, scheduled separately, and doesn't block this document.
- **O-6. E2E-03.** Liam amendment v0.4.2 O-E: a gateway-attempt end-to-end test that assumed CONNECT needs redesign. Owned by Liam, not changed here.

---

## Ratification Record

| Field | Value |
|---|---|
| Decision | **Ratified**: the session agent key is injected only on nono-proxy's loopback service routes, never inside a CONNECT tunnel; only the session's confined process tree may use a route, enforced by the job-object caller check (§2) |
| Date | 2026-12-03 (intent date 2026-10-22) |
| Ratified by | Oscar Mack, program lead (architecture and risk decisions), via re-ratification of `DECISION_agent-key-service-scope.md` Revision 3 |
| Reviewed by | nono maintainer (answers to O-1 to O-5: fiskroad issue #17) and popeye owner ("no change to `POPEYE_v0.4.2` or `POPEYE_v0.4.4`": fiskroad PR #15 comments). Both reviews of this text are recorded on fiskroad PR #19 |
| Ratified together with | `DECISION_agent-key-service-scope.md` Revision 3, re-ratification required by the change-control clauses of `NONO_v0.4.2` and `NONO_v0.4.4` |
| Residual risk accepted | §4: SNI fronting by exact alias; same-user processes that can tamper with the child; OS-installed roots trusted on the upstream leg; the PID-reuse window |
| Effect | `NONO_v0.4.2` §3 (last paragraph) and `NONO_v0.4.4` §3 (third bullet) carry supersession banners for their CONNECT-host matching text, with bodies unchanged. Liam's Ratification Record reference to "the `NONO_v0.4.2` §2–§3 revision" resolves to this document |
| Change control | Any change requires a matching change to `POPEYE_v0.4.4.md` (or a recorded "no change") and re-ratification of `DECISION_agent-key-service-scope.md` |
