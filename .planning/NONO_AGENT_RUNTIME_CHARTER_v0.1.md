# Nono Governed Agent Runtime — Charter v0.1

Version: 0.1
Status: **Draft charter for a nono extension phase** — requires the same approval gate as any new component boundary. Charters no code until §7's entry criteria hold.
Repository: nono (as a phase, not a fork). Native phase conventions apply.
Relationship: extends `NONO_v0.4` §2 (local agent egress) and the Composite Integrity phase (`NONO_WINDOWS_DESIGN_REVIEW` G-WIN-1, G-WIN-5); consumes `POPEYE_v0.4` §2 (agent principals).
Primary post-read action: approve or reject the boundary in §3 — specifically the refusal list, which is what keeps this from becoming a product we don't want to be in.

---

## 1. Why This Phase Exists

POC-1 and v0.3 gave nono one job: make sure AI *model* traffic goes through the gateway. That job assumed the interesting activity on a workstation was a person or app calling a model.

That assumption is expiring. Agents now run **on the workstation** — coding agents in terminals and editors, desktop assistants, local MCP tool servers — and they do governed-relevant work that never looks like model traffic: reading files, invoking local tools, calling internal APIs. `NONO_v0.4` §3 states the honest position: an agent operating against local files or a same-machine tool server is **invisible to network-level blocking**, and that is a real gap with no cheap answer.

This charter is the non-cheap answer. Instead of trying to *see* local agents from the outside, nono becomes the thing local agents *run inside*: a governed runtime. The containment stack nono already has — AppContainer, restricted token, low-integrity, WFP, and (post-Phase-64) the minifilter — was built to contain untrusted tool processes. An agent **is** an untrusted tool process. The engineering is largely re-aiming what exists, not building new mechanism.

**The market context, briefly** (for the "why now"): enterprise agent adoption is outrunning agent governance — that inversion is the whole industry story of 2026 — and endpoint agents are the least-governed tier. The one commercial player in no-decryption endpoint AI governance is macOS-first. The Windows-native containment stack in this repo is the asset they don't have. This phase is the program's most defensible extension precisely because the hard part is already written.

## 2. What "Governed Runtime" Means

One sentence: **an agent process launched under nono runs inside the full containment composite, reaches models only through the gateway with an injected short-lived agent credential, reaches local tools only through an allowlist, and produces a content-free receipt proving all of that held.**

Decomposed:

1. **Contained execution.** The agent host process (a CLI agent, an editor's agent process, an MCP server) launches under nono's composite: AppContainer + restricted token + low-integrity + WFP scope, with per-file policy once the minifilter is production (Phase 64). The agent gets a *workspace*, not a machine.
2. **Gateway-only egress, credential injected.** All model traffic exits via the proxy to the gateway. The credential injected is a **short-lived agent-principal key** issued per session (`POPEYE_v0.4` §2.2) carrying `agent_id` and `on_behalf_of` — so attribution and metering are correct without the agent ever holding a durable secret.
3. **Local tool policy at the transport level.** MCP servers and tool endpoints the agent may reach are allowlisted by destination; everything else is refused. nono enforces *which* tool servers are reachable — never what the calls mean (that is olive's tool policy, by charter).
4. **Enforcement receipts.** Per session, nono emits a content-free receipt: which containment layers were confirmed active, which profile applied, which egress paths were used or refused. This is G-WIN-5 made concrete — the endpoint's analogue of the Answer Trace Envelope: not what the agent did, but under what containment it did it.

## 3. Boundary

### Owns
- Launch and containment of designated agent processes ("governed launch").
- Egress enforcement and gateway credential injection for contained agents.
- Destination-level allowlisting of local/remote MCP and tool endpoints.
- Session enforcement receipts, in the endpoint-detection schema family.
- The fail-direction contract for the runtime (which layers are mandatory for a "governed" claim).

### Refuses to own
- **Building or bundling an assistant.** The moment nono ships its own AI helper it competes with every desktop-agent vendor instead of governing all of them. nono is the venue, never the act.
- **Agent orchestration.** No task queues, no planning, no multi-agent coordination.
- **Semantic tool policy.** Which tools an agent may *use for what* is olive's (`OLIVE_CHARTER_v0.4` §5). nono enforces reachability, not meaning.
- **Payload inspection.** The `NONO_v0.4` boundary stands: destination and credential, never content.
- **Non-agent process governance.** General endpoint security remains the estate's EDR; nono governs AI paths.

## 4. Requirements

| REQ | Requirement | TC | Test criteria | Method |
|---|---|---|---|---|
| REQ-RUN-01 | A governed-launched agent runs under every mandatory containment layer, or launch fails closed with a distinct error | TC-RUN-01 | Disable one mandatory layer in a fixture; launch refuses and names the layer | CI + DEMO |
| REQ-RUN-02 | nono never reports a session as "governed" unless all mandatory layers self-attested at start | TC-RUN-02 | Receipt absent/partial when a layer is inert; no silent degraded mode | CI |
| REQ-RUN-03 | Contained agents reach model providers only via the gateway path with an injected agent-principal key | TC-RUN-03 | Direct-provider attempt from inside containment is blocked and detected | DEMO |
| REQ-RUN-04 | The injected credential is session-scoped and short-lived; no durable secret is readable from the agent workspace | TC-RUN-04 | Workspace scan post-session finds no credential material; expired key refused upstream | CI |
| REQ-RUN-05 | Tool/MCP destinations outside the allowlist are refused and emit a detection | TC-RUN-05 | Non-approved local MCP server attempt blocked; detection in existing schema, content-free | CI + DEMO |
| REQ-RUN-06 | Session receipts carry layers, profile, and egress outcomes — never prompts, tool arguments, or file contents | TC-RUN-06 | Schema validation + negative test injecting content-shaped fields | CI |
| REQ-RUN-07 | Receipts join to gateway ledger rows via the agent session (key/agent_id), completing endpoint-to-ledger attribution | TC-RUN-07 | One governed session: receipt ↔ ledger rows reconcile | DEMO |

## 5. What This Is Not (the honest limits, carried forward)

- An agent the user runs *outside* governed launch remains partially visible at best — network egress only. The runtime governs what it launches; it does not claim the whole machine. Say so in every demo (the `NONO_v0.4` §3 rule).
- Receipts prove containment was *active*, not that containment is *unbreakable*. Escape-resistance work stays in the Composite Integrity phase where it belongs.
- This is Windows-native. The upstream (Unix) relationship is unchanged; whether upstream wants a parallel concept is their call, flagged, not assumed.

## 6. Open Decisions

1. **First agent host.** Recommendation: a terminal coding agent (single process, clear workspace, no GUI hooks) before any editor-embedded or computer-use agent. Cheapest containment story, most common real workload.
2. **Profile distribution.** Governed-launch profiles via the same fleet channel as the driver rollout (Intune), or per-machine config first for the POC.
3. **Receipt transport.** Same JSONL channel as detections (recommended — one pipeline) vs a separate stream.
4. **Naming.** "Governed launch" / "agent workspace" used here; the phase name is the maintainer's call per repo convention.

## 7. Entry Criteria

1. `NONO_v0.4` outstanding work landed: `twg-gateway-only` profile and detection emission in `endpoint-detection/0.1`.
2. Composite Integrity items 1–2 (fail-direction contract; enforcement receipts plumbing) — REQ-RUN-01/02 are unbuildable without them.
3. `POPEYE_v0.4` agent principals live (short-lived agent keys are the credential this runtime injects).
4. Program-lead approval of §3's boundary, explicitly including the refusal list.
