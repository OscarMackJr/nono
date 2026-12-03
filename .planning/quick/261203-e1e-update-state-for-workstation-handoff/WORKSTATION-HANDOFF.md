# Workstation handoff: 2026-12-03

**Branch:** `milestone/v2.13-carryforward-closeout` (pull it on the new workstation; this commit is its tip).
**Why this file exists:** the usual resume sources do not travel. `.planning/HANDOFF.json` and every
`.continue-here.md` are gitignored, Claude's memory is per-machine, and session scratch is per-machine.
This file is the tracked copy of what they held. Read it before `/gsd-resume-work` or `/gsd-progress`.

## Where things stand

| Item | State |
|---|---|
| Phase 126.1 (agent-key session contract, NONO v0.4.1-v0.4.3) | Round 8, paused at plan 99 Task 3: the **seventh operator UAT**. Plans 90-98 done; plan 99 Tasks 1-2 done with a partial SUMMARY. |
| Phase 126.3 (route caller check, NONO v0.4.5) | **Planned and operator-APPROVED 2026-12-03.** 11 plans / 6 waves (`ab2b2a72`). Execution gated on 126.1 closing (plans 01, 02, 04 check this first). |
| Phase 126.2 (task binding, NONO v0.4.4) | Roadmapped; runs AFTER 126.3 (operator decision 2026-12-03). Its criterion 4 now covers sitcip/nexus on v0.4.5 routes. |
| Phase 127 (release reconcile) | Depends on 121-126, 126.1, 126.3, 126.2. |
| Specs | `specs/NONO_v0.4.5.md`, `NONO_v0.4.4.md`, `NONO_v0.4.2.md` vendored byte-identical from the ratified source (PR #16, merged `26dd05d3`; hashes in `126.3-BRIEF.md`). |

## Resume order

1. **126.1 seventh UAT (operator).** Steps 0-8 are in
   `.planning/phases/126.1-agent-key-session-contract/126.1-99-SUMMARY.md`, section "Task 3". Follow the
   harness order (prepare first). Between prepare and cleanup: no `nono run`, no nono-agentd, no
   `nono-sandbox-cli` cargo test, and the PreToolUse sandbox-the-tools hook disabled.
2. **126.1 close-out (Claude), after "approved":** append the seventh run to `126.1-UAT.md` from the logs
   (that file alone); a contract correction only if a row contradicts it, in its own `docs(126.1-99)` commit,
   then `cargo test -p nono-sandbox-cli --test contract_cites`; complete the 99 SUMMARY; round-8 code review
   of `879c6262^..HEAD` in three parts (A proxy; B sink, core, broker, verify; C session, profile, UAT
   harness); then a fix round or `/gsd-verify-work`.
3. **Liam handoff** once 126.1 is verified: clean tracked tree first, then send the hash to the Liam
   session with: the real sink is Hardened, O1 = WriteRestricted, Liam's services need the admin reinstall.
4. **`/gsd-execute-phase 126.3`.** Operator checkpoints: plan 04 stops if its connection-table probe
   disagrees with the research; plan 11 ends with a code-review sign-off and a PR that is NOT merged.
5. Then Phase 126.2 (`/gsd-plan-phase 126.2`).

## Check before running the UAT on a different machine

The seventh UAT measures **this** machine's real receipt sink. On the original workstation the operator
migrated `C:\ProgramData\nono\receipts` to the Hardened shape on 2026-10-26, and step 1 expects
`real_sink_verdict=Hardened(None)`. A different workstation has its own sink, which will not be Hardened
unless migrated, and its own nono-agentd install. Decide first:

- run the seventh UAT on the original workstation, or
- on the new one: install and sign the build (elevated reinstall), migrate its sink to Hardened with the
  setup block in `proj/AGENT-KEY-SESSION-CONTRACT.md`, and record the machine change in `126.1-UAT.md`.

## What does not travel

| Item | Where it lives | Impact |
|---|---|---|
| 126.1 resume note | `.planning/phases/126.1-agent-key-session-contract/.continue-here.md` (gitignored) | Content summarised here; the tracked 99 SUMMARY has the full UAT steps. Its "nothing is pushed" line is stale: the branch is on origin. |
| `.planning/HANDOFF.json` | gitignored, already stale (pins `50c4c67d`) | Only record of older CI-red diagnoses; not needed for the steps above. |
| Plan-99 gate logs and snapshots | original workstation's session temp dir | Evidence only; results are in the 99 SUMMARY. |
| Executor rules for 126.1 round 8 | session scratch `executor-rules-126.1-r8.md` | Re-derive from the summary below. |
| `.planning/NONO_AGENT_RUNTIME_CHARTER_v0.1.md` | untracked, original workstation only | Undispositioned operator doc; copy it by hand if wanted. |
| 19 ` M` files under `crates/` and `bindings/` | original workstation | EOL/stat phantoms: `git diff` and `git diff --ignore-cr-at-eol` are both empty. Nothing to carry. |

**Round-8 executor rules (summary):** sequential; perturbations restored by explicit edit, never
`git checkout -- crates/`; DCO sign-off plus the Co-Authored-By trailer; explicit staging only; no SDK
STATE/ROADMAP writers; no push without the operator; a `cargo test` selector must exit 0 AND run at least one
test; run `profile_drafts_test` with stdin from `/dev/null` (it still stalls on `nono profile promote`
console input: deferred 75); use `python`, not `python3`.

## New workstation prerequisites

- Rust toolchain per `rust-toolchain.toml`; package names are `nono-sandbox`, `nono-sandbox-proxy`,
  `nono-sandbox-cli` (`--bin nono`, no lib target).
- `make` was not installed on the original host; the gates are run as raw cargo commands.
- Cross-target clippy (`.planning/templates/cross-target-verify-checklist.md`): Docker + `cross` for
  linux-gnu; zig + `cargo-zigbuild` for apple-darwin with `SDKROOT` unset. The apple-darwin gate for 126.1
  round 8 is still OPEN (zig was missing on the original host; 99 SUMMARY step 8, deferred 76).
- Windows broker runs need a real console: run UAT scripts and supervised `nono run` from PowerShell, not
  git-bash/MSYS (GLE=87).
- The Liam repo checkout (for `scripts/nono-reinstall.ps1`) and admin rights for reinstall and the
  elevated UAT blocks.

## Operator decisions recorded so far only in local memory

- 2026-12-03: 126.3 runs before 126.2; both wait for 126.1 to close.
- 2026-12-03: 126.3 planned without a CONTEXT.md (spec and brief carry the decisions); research first.
- 2026-12-03: the Windows caller verifier lives in nono-proxy under `cfg(windows)`; nono-cli only binds the
  session job handle.
- 2026-12-03: an agent-session profile route is refused when its first path segment is `svc` in any case.
- 2026-12-03: the 126.3 plans are approved.
- `gsd-tools gap-analysis` reports 57/57 uncovered for 126.3: ignore it; it reads the milestone's own
  requirements, while the REQ-END ids live in `specs/NONO_v0.4.5.md`.

See also `WORKSTATION-SETUP.md` in this directory: tools to install and the readiness tests.
