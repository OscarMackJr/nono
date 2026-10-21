# Phase 126: D-04 finding - read-deny outside every allow, per Windows token arm

Status: FOR OPERATOR DECISION (D-23). Recorded, not fixed. This phase does not edit the published page.

**Question.** Is a read of a path outside every allow denied on each Windows confinement arm?

| Arm (how reached) | Confinement | Read of a path outside every allow | Evidence |
|---|---|---|---|
| AppContainer (daemon `spawn_appcontainer_process_suspended`) | per-run lowbox, zero capabilities, package-SID DACL grants only | Denied by the AppContainer access check (except objects readable by ALL APPLICATION PACKAGES / the package SID) | ADR-119 section 5; `windows.rs` corrections |
| BrokerLaunchNoPty | broker Medium, child per-run AppContainer lowbox at Low IL | Denied (AppContainer) | `nono-shell-broker/src/main.rs`, ADR-119 section 2 |
| BrokerLaunch (PTY) | Low-IL primary token, no AppContainer | NOT restricted for reads; writes bounded by MIC NO_WRITE_UP | `windows.rs` "Read -> Low IL subject can read" |
| WriteRestricted | restricted token, restricting SID | NOT restricted for reads (restricting-SID pass checks write access only) | `windows.rs` |
| LowIlPrimary | Low-IL primary | NOT restricted for reads | `exec_strategy_windows/launch.rs` |
| Null (detached) | caller identity | unconfined | `exec_strategy_windows/launch.rs` |

**Conclusion.** Read-deny outside an allow is enforced only on the two AppContainer arms. On BrokerLaunch (PTY), WriteRestricted and LowIlPrimary the confined child can read anything the user can read, and only writes are bounded.

## The over-claim

`docs/cli/internals/security-boundary.mdx:81-87` says the filesystem guarantee is "enforced by ... mandatory integrity levels + DACLs on Windows. All three enforce **which paths** a confined process may reach." That is true for writes on every confined arm and for reads on the two AppContainer arms only. A reader can take it to mean a confined Windows child cannot read outside its grants, which is false on BrokerLaunch, WriteRestricted and LowIlPrimary. The ADR-65 sentence below it (no per-file read policy inside one directory) does not cover reads outside all grants.

Contrast, the honest dev-doc lines: `docs/cli/development/windows-filesystem-parity-contract.mdx` ("not yet a full Windows-native read-deny boundary for arbitrary processes"; "relies on launch-time validation plus the low-integrity write boundary").

## Assumption A7

The AppContainer rows are taken from ADR-119 and broker documentation; they were not re-measured in this phase.

## Handling

- Phase 126 makes no claim beyond launch-time refusal of deny-within-allow overlaps (D-01); it claims nothing about reads outside allows.
- The page `docs/cli/internals/security-boundary.mdx` is not edited in this phase.
- Follow-up for the operator: optionally run a live AppContainer read-deny probe (HUMAN-UAT row 7), then decide the wording fix to the published boundary statement.
