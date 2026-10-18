# Phase 124: Unix-Tier Security Parity - Discussion Log

> **Audit trail only.** Do not use this file as input to planning, research, or execution agents.
> The decisions are captured in CONTEXT.md. This log keeps the alternatives that were considered.

**Date:** 2026-10-18
**Phase:** 124-unix-tier-security-parity
**Mode:** `--auto`. The operator asked the run to "go as far as you can unattended". Every gray area was auto-selected and resolved with the recommended option. The operator has not reviewed them.
**Areas discussed (all auto-selected):** the caps snapshot for @git origins, the definition of agent-writable, the 7cwr fix shape, Seatbelt rule ordering, the proxy socket deny, #1590 scope, #2042 plumbing, upstream integration tests, the optional PRs, and where Unix tests run.

---

| Area | Question | Options | Selected |
|---|---|---|---|
| Caps snapshot | Which caps decide whether an @git origin is agent-writable? | (a) Pre-computed write grants, taken before token expansion (recommended); (b) the partial `outer_caps` at expansion time, as upstream does | (a) → D-12a |
| Agent-writable | How is "agent-writable" decided? | (a) The Phase 123 WR-04 writable-root helper, symlink-aware (recommended); (b) upstream's `caps_grant` with Write, plus canonicalization | (a), falling back to (b) → D-12b |
| 7cwr | How is the worktree/common-dir redirect closed? | (a) Keep `git rev-parse`, add a post-resolution containment and backlink check, and scrub `GIT_*` (recommended); (b) port upstream's `resolve_git_dir` / `verify_worktree_backlink` | (a) → D-12c |
| Dropped value | What happens to a dropped @git value? | (a) A warn log and the value is dropped (recommended, upstream semantics); (b) fatal | (a) → D-12d |
| Seatbelt ordering | Where are network platform rules emitted? | (a) Port `is_network_platform_rule`, so network rules come after the network section (recommended); (b) keep the single loop | (a) → D-08 |
| Proxy socket deny | Should `proxy_runtime.rs` change to a `subpath` deny? | (a) No: it is a leaf socket, recorded as ALREADY SAFE with a test (recommended); (b) yes | (a) → D-11 |
| #1590 scope | How much of #1590 is ported? | (a) Arch guard plus the TCP-only baseline on `SeccompOpts` (recommended); (b) the full port, including `LinuxSandboxPolicy` and staging | (a) → D-12 |
| #2042 plumbing | How do the connect ports reach the supervisor? | (a) Explicit `proxy_connect_ports` / `_ranges` fields (recommended); (b) a `caps` field on `SupervisorConfig` | (a) → D-13c |
| Upstream integration tests | How are the upstream socket tests brought in? | (a) Rewrite them on the fork harness (recommended); (b) import `nono_test!` | (a) → D-10 |
| #1637 | Absorb #1637? | (a) ABSORB; the `"` escape is a security fix (recommended); (b) DEFER | (a) → D-14 |
| #1657 | Absorb #1657? | (a) ABSORB the policy.rs half and SKIP the claude-json half (recommended); (b) DEFER the whole PR | (a) → D-14b |
| #1876 | Absorb #1876? | (a) DEFER, since the FFI change would force binding rebuilds (recommended); (b) ABSORB and rebuild nono-py and nono-ts | (a) → D-15 |
| Unix test host | How is macOS runtime proof obtained? | (a) Compile locally, use profile-text unit tests for perturbation proofs, and put the runtime check in HUMAN-UAT (recommended; the push hold blocks CI); (b) push to get macOS CI | (a) → D-06 |

## Claude's Discretion
- Wave layout, where the profile-text tests live, and the disposition doc filename.

## Deferred Ideas
- #1876 DNS opt-out.
- The #1590 staging and `LinuxSandboxPolicy` refactor.
- The #1657 claude-json half.
- The upstream #1780 git resolver.
- `sanitize_broker_path_for_binary`.

## Research follow-ups (auto-resolved after 124-RESEARCH.md)

| Question | Options | Selected |
|---|---|---|
| Should the dead `emit_protected_root_deny_rules` be wired? | (a) Leave it dead and don't claim coverage (recommended); (b) wire it | (a) → D-16 |
| What does the openat-notify filter do on an arch mismatch? | (a) ALLOW, per upstream, with deny on the network filters (recommended); (b) deny on every filter | (a) → D-17 |
| What happens to a dropped value in a deny list? | (a) Keep it, with a warning (recommended, fail closed); (b) drop it | (a) → D-18 |
| How wide is the write snapshot? | (a) A fixed point over every write source (recommended); (b) literal entries only | (a) → D-19 |
| How is `git` resolved? | (a) Absolute PATH entries, plus a filter on agent-writable entries, plus a `GIT_*` scrub (recommended, most restrictive); (b) absolute PATH entries only | (a) → D-20 |
| Where does the TcpOnly baseline apply? | (a) Stacked on ProxyOnly as well (recommended); (b) edit the proxy filter | (a) → D-21 |
