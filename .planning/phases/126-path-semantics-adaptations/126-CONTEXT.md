# Phase 126: Path-Semantics Adaptations - Context

**Gathered:** 2026-10-20
**Status:** Ready for planning

<domain>
## Phase Boundary

Profile path features behave correctly under Windows path rules (WPATH-01..03):

- **WPATH-01 (#1580):** glob patterns in `filesystem` fields. A glob deny cannot be evaded by case, 8.3 short names, ADS, `\\?\`, drive-relative forms, or junction hops. The NEP-0005 path-handling list is the checklist.
- **WPATH-02 (#1776, #1807, #1521, #1564):** multi-hop links resolve as reparse chains, non-UTF-8 arguments are carried as `OsString`, `PWD`/cwd is correct on Windows, and the write_file wiring copy preserves permissions per Windows semantics.
- **WPATH-03 (#2019 spike):** a yes/no answer to "does a file grant defeat `filesystem.deny`?", with a failing test if yes, and (per D-07) the fix.

**Precondition found during discussion.** This is a code read; the researcher MUST confirm it. `policy::validate_deny_overlaps` (`crates/nono-cli/src/policy.rs:1355`) starts with `if !cfg!(target_os = "linux") { return Ok(()); }`. On Windows the only deny-side step is `caps.remove_exact_file_caps_for_paths` (`capability_ext.rs:~1289`), which drops only grants that exactly equal a deny path. No deny ACE protects user data either: wave-1 inventory D1 says `deny_sid_on_path`'s sole caller is the receipt sink. So a `filesystem.deny` under an allowed directory looks unenforced on Windows today. WPATH-01 is meaningless until deny-within-allow is handled, so fixing that is in scope as the base of this phase (D-01..D-04).

</domain>

<decisions>
## Implementation Decisions

### Carried forward (already decided; do not re-ask)
- **D-00:** The process rules of Phase 125 D-01 (inherited from 122 D-04 / 123 D-01 / 124 D-01) apply unchanged:
  - Every new test is RED on the pre-change fork and gets a perturbation proof. Perturbation runs are sequential, with no `crates/` edits while one runs.
  - Cfg-gated Unix code gets cross-target clippy on both targets: `cross` for linux-gnu, and `cargo-zigbuild` for darwin with `SDKROOT` unset.
  - Every test selector must run at least one test. The package names are `nono-sandbox`, `nono-sandbox-proxy` and `nono-sandbox-cli` (`--bin nono`).
  - The Windows `--bin nono` baseline is 9 known failures.
  - Never run the gsd-sdk STATE/ROADMAP writers.
  - `make` is absent on this host.
  - Write in binary mode so CRLF doesn't break `include_str!` scans.
  - `.planning/` text describes fork behaviour only.

  Also carried forward:
  - Disposition vocabulary: ABSORB / ADAPTED / ALREADY PRESENT / ALREADY SAFE / SKIP / DEFER, each backed by a symbol-level read (125 D-03).
  - Plan by CLASS, not by finding, with a test asserting the rule is the same across mirror sites (125 D-04).
  - 125 D-21 explicitly handed the WPATH-03 refinement of `deny_paths` / `matching_deny_path` (#1556 data model, absorbed in 125) to this phase. Build on that model rather than adding a parallel one.

### What deny means on Windows (precondition for WPATH-01)
- **D-01:** **Deny-within-allow refuses to start on Windows**, the same as Linux. `validate_deny_overlaps` (or its successor) runs on Windows, and the launch aborts with the conflict list when a deny path, literal or glob-derived (D-10), falls under an allowed directory. The user resolves it by narrowing the allow or lifting the deny with the existing override (`apply_deny_overrides` / `bypass_protection`).
  - No deny ACEs on user data.
  - No new per-file read claim, so ADR-65 and the Phase 119 boundary wording stay true.
  - macOS behaviour is unchanged (Seatbelt deny is enforceable).
  - The error text must be Windows-accurate. Today's message says "Landlock ... on Linux".
- **D-02:** **Built-ins get their data fixed, not exemptions.** The researcher enumerates every built-in profile × policy group as resolved on Windows. Any combination that trips D-01 has its allow narrowed or its deny moved in `crates/nono-cli/data/policy.json`. Extend `test_all_groups_no_deny_within_allow_overlap` (`policy.rs:~2787`), or add a sibling test, so that it asserts no Windows-resolved built-in has deny-within-allow.
- **D-03:** **One shared check covers every Windows launch path:** direct `nono run`, supervised, the `nono agent launch` daemon, and tool-sandbox hook wrapping. The check sits where caps are finalized, and a structural test asserts that every launch path routes through it (D-04 class rule). The `PreparedCaps::deny_paths` re-validation (`capability_ext.rs:~2098-2153`) is the existing precedent.
- **D-04:** **Researcher item, no decision needed:** establish per Windows token arm (AppContainer, WriteRestricted, LowIlPrimary, BrokerLaunch, BrokerLaunchNoPty) whether a read-deny OUTSIDE every allow is actually enforced by composition. On Low-IL arms the child may be able to read anything the user can read. Do NOT expand claims to cover it. If the shipped boundary docs (Phase 119 / `proj/ADR-119-*`) claim more than the code does, record it as a finding and bring it to the operator. It is not fixed in this phase.

### WPATH-03: #2019 file grant vs deny
- **D-05:** **Semantics: an explicit file grant inside a denied path refuses to start unless the deny is explicitly overridden.** The overlap check stops skipping file caps (`if cap.is_file { continue; }`); it catches a file cap whose resolved path is under a deny path. Explicit over implicit. Upstream's `EffectiveDenyPolicy` / `AppliedBypass` "grant wins and is recorded" model is NOT adopted. Disposition #2019: ADAPTED, with the divergence and its rationale recorded.
- **D-06:** **The spike answers yes/no for all three platforms.** The check is in shared `policy.rs`. Linux is answered via `cross test`. macOS is answered by reasoning about Seatbelt deny-over-allow precedence plus a zigbuild compile check; it is expected to answer no. Fix wherever the answer is yes. The spike result is recorded as a short artifact (yes/no per platform plus evidence).
- **D-07:** **The RED test and the fix both land in 126.** The spike's failing test is the RED test, and the fix lands in the same plan with the D-00 RED, perturbation and green flow. No `#[ignore]`d failing test is carried into the 0.81.0 release.

### WPATH-01: glob canonicalization
- **D-08:** **Comparison basis on Windows:** canonicalize both the deny side and the allow side through the fork's existing canonicalizer (final path: expands 8.3 names, resolves junctions and symlinks, strips `\\?\`).
  - For a non-existent tail, canonicalize the longest existing ancestor and append the lexical remainder.
  - Then compare by components, ignoring case.
  - Never a string prefix (CLAUDE.md footgun #1). Note that `Path::starts_with` on Windows compares components case-sensitively, so the current check would also miss a case variant.
  - The same comparison helper is used at every deny-matching site (D-04 class rule).
- **D-09:** **Rejected at profile load (fail closed) on Windows:**
  - ADS syntax: any `:` outside the drive designator.
  - Drive-relative forms (`C:foo`).
  - Device and NT namespaces (`\\.\`, `\\?\GLOBALROOT`, `\??\`, and similar). Plain `\\?\C:\...` is stripped and accepted.
  - Literal 8.3 short-name segments (`~N`) in patterns.

  Rejection names the offending pattern and the rule.
- **D-10:** **Expansion is done at launch, plus a static subtree check.** Glob matches are expanded at launch for the overlap check. In addition, the glob's literal (non-wildcard) prefix is treated as a deny root for overlap purposes: if any allowed directory contains that prefix, the launch refuses. Files that match and are created mid-session therefore cannot slip through.
- **D-11:** **Consequence, accepted by the operator:** on Windows (and Linux), a glob deny is a **launch-time safety assertion** ("refuse to run if my grants would expose anything matching this"). It is never an in-tree carve-out. Document this in the profile docs for Windows and Linux. The error names the glob and the covering allow, and suggests narrowing the allow.
- **D-12:** **UNC paths are accepted** in deny and allow. They are case-folded and compared on what the redirector canonicalization returns, with no 8.3 or junction resolution assumed. If resolution fails, the launch refuses rather than skipping the check.

### WPATH-02 bundle
- **D-13:** **#1776 reparse chains: ADAPTED.** Classify each reparse point by its name-surrogate bit (`IsReparseTagNameSurrogate`):
  - SYMLINK and MOUNT_POINT (junction) are followed hop by hop, up to upstream's `MAX_SYMLINK_HOPS`, and every hop location is deny-checked (mirrors upstream `collect_symlink_hops`).
  - Non-name-surrogate tags (OneDrive cloud placeholders, dedup, WOF) are treated as plain files.
  - Any other name-surrogate tag, AppExecLink included, fails closed.
  - Exceeding the hop cap fails closed.
  - `crates/nono/src/undo/link.rs` (`is_reparse_attributes`, `FILE_FLAG_OPEN_REPARSE_POINT`) is the existing primitive to build on or share.
- **D-14:** **#1521 non-UTF-8 argv: ADAPTED.** The exec path is lossless: `OsString`/UTF-16 from clap to `CreateProcessW` and the broker args, with no `to_str()`/`to_string_lossy` on argv. The test uses an unpaired-surrogate argument. Audit, receipt and diagnostic output use an escaped representation and never fail the launch because of it.
- **D-15:** **#1564 PWD/cwd: ADAPTED.**
  - If `PWD` is present in the inherited env (MSYS/git-bash/Cygwin), rewrite it to the workdir.
  - Strip the hidden per-drive `=X:` cwd variables that point at the parent's directories, keeping only the workdir drive's entry, set to the workdir.
  - Native tools are unaffected.
  - Apply on every Windows launch path (D-04 class rule).
- **D-16:** **#1807 permission-preserving copy: ADAPTED.** Preserve the read-only and hidden attributes only. The new file takes the destination's inherited DACL. Explicit ACEs from the source are NEVER copied, because they can carry nono's per-session SID grants or a stale deny. The researcher first confirms what the fork's "write_file wiring" copy path is (symbol-level). If it is absent, the disposition is decided on that evidence.

### Claude's Discretion
- How the shared comparison and canonicalization helper is factored (core library primitive versus CLI), within ADR-86. Policy stays in the CLI, and a path-normalization primitive may live in core.
- The exact `MAX_SYMLINK_HOPS` value, matched to upstream unless the researcher finds a Windows reason to differ.
- The wording of the error and refusal messages, provided D-11's content requirements are met.

</decisions>

<canonical_refs>
## Canonical References

**Downstream agents MUST read these before planning or implementing.**

### Scope and dispositions
- `.planning/REQUIREMENTS.md` §"Path-Semantics Adaptations (WPATH)" — WPATH-01..03 text
- `.planning/ROADMAP.md` §"Phase 126" — goal and success criteria
- `.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md` — rows #1580 (l.87), #2019 (l.113), #1776 (l.117), #1564 (l.129), #1521 (l.130), #1807 (l.158); §"Phase 126" (l.457); §4 NEP-0005 analysis
- `.planning/phases/125-supervisor-approval-prompts-diagnostics-on-windows/125-CONTEXT.md` — D-01 process rules, D-03 vocabulary, D-04 class rule, D-21 (#1556 deny data model handed to 126)

### Windows security model and claim boundary
- `proj/ADR-119-windows-technique-decision-log.md` — technique rulings and the per-file read policy stance (the minifilter is not built)
- `proj/SPEC-windows-fail-direction-contract.md` — fail-direction per layer; fail secure on an unsupported shape
- `proj/SPEC-windows-verification-wave-1.md` §deny-ACE inventory (D1) — no confinement depends on a deny ACE today
- `proj/ADR-86-library-boundary-convergence.md` — library/CLI boundary for where the helpers live
- `.planning/phases/119-security-model-boundary-statement/119-CONTEXT.md` — what the boundary statement claims (needed for D-04)

### Code
- `crates/nono-cli/src/policy.rs` — `validate_deny_overlaps` (:1355), `find_denied_user_grants`, `add_deny_access_rules` (:728), `apply_deny_overrides` (:1110), `test_all_groups_no_deny_within_allow_overlap` (:~2787)
- `crates/nono-cli/src/capability_ext.rs` — deny finalization (:~1283-1300), `PreparedCaps::deny_paths` (:632-641, test :~2103)
- `crates/nono/src/undo/link.rs` — the existing reparse-point primitives
- `crates/nono-cli/src/exec_strategy_windows/launch.rs` — `OsString` broker args (:~1415-1428, :~2727), env construction for D-15
- `crates/nono-cli/data/policy.json` — the built-in groups and profiles for D-02

</canonical_refs>

<code_context>
## Existing Code Insights

### Reusable Assets
- `validate_deny_overlaps` plus the `PreparedCaps::deny_paths` re-validation: the D-01/D-03 check already exists for Linux and needs its platform gate and comparison widened.
- `apply_deny_overrides` / `bypass_protection`: the existing explicit escape hatch that D-01/D-05 point users to.
- `undo::link::{is_reparse_attributes, is_link_or_reparse}` and the `FILE_FLAG_OPEN_REPARSE_POINT` open: the starting primitive for D-13.
- The 125 #1556 `deny_paths` / `matching_deny_path` data model, which D-08 refines.
- The Windows env-var case-insensitive deny matching in `launch.rs` (tests :~6820-6876): precedent for Windows case semantics.

### Established Patterns
- Fail closed with a conflict list, a preview limit of 5, and a remediation sentence (`validate_deny_overlaps` error shape).
- Component-based path comparison only. Canonicalize at the enforcement boundary.
- Class-rule tests that enumerate the mirror sites (125 D-04/D-18).

### Integration Points
- Where caps are finalized for each Windows launch path (direct, supervised, daemon, hook): D-03 must reach all of them.
- The profile load and parse path for D-09 rejections.
- The Windows child env builder for D-15.

</code_context>

<specifics>
## Specific Ideas

- The operator explicitly accepted that glob denies become launch-time safety assertions (D-11), and wants this stated plainly in docs and in the error text.
- The deny-within-allow gap is a fork-only Windows defect (upstream has no Windows backend). Describe it in `.planning/` as fork behaviour; there is no upstream disclosure angle.

</specifics>

<deferred>
## Deferred Ideas

- Enforcing deny-within-allow on the AppContainer arm with package-SID deny ACEs. This was considered and rejected for this phase, because it would make a new per-path read claim requiring ADR-65/119 re-ratification. Revisit only by operator decision.
- Upstream #2019 `EffectiveDenyPolicy` / `AppliedBypass` "grant wins, recorded" model. Not adopted (D-05).
- If D-04 finds an over-claim in the boundary docs: the fix goes to a follow-up and is brought to the operator.

### Reviewed Todos (not folded)
- `20261017-windows-redaction-policy-gap.md` — Windows ignores redaction extras in session metadata. It matched on keywords only and is not about path semantics.
- `20260816-ci-gates-outlived-their-scope.md` — CI gate cleanup; tooling, out of scope.
- `20260611-msi-vcredist-prereq.md`, `20260611-poc-cert-broker-clean-host.md` — keyword matches only; out of scope.

</deferred>


<post_research_decisions>
## Post-Research Decisions (operator, 2026-10-20, during /gsd-plan-phase 126)

The researcher (126-RESEARCH.md) confirmed the D-01 precondition and raised corrections. The operator answered:

- **D-17:** **D-13 amended: AppExecLink is a plain file.** AppExecLink (`0x8000001B`) is NOT a name-surrogate tag, so D-13's "AppExecLink included, fails closed" is struck. Rule is now purely the name-surrogate bit: SYMLINK/MOUNT_POINT followed hop-by-hop (cap 40, matching upstream `MAX_SYMLINK_HOPS`; exceeding fails closed), all other name-surrogate tags fail closed, all non-surrogate tags (AppExecLink, cloud placeholders, dedup, WOF) are plain files.
- **D-18:** **Globs are deny-only.** WPATH-01 is a new feature in the fork (#1580 absent; today a `*` in a deny entry is a silent literal that matches nothing). Glob metacharacters in allow entries are rejected at profile load (fail closed), naming the entry.
- **D-19:** **F-1 fixed in 126:** the `--config` manifest branch (`sandbox_prepare.rs` ~458-525) must carry `filesystem.deny` into `deny_paths` and through the shared check, on every platform.
- **D-20:** **F-2 fixed in 126:** the daemon (`build_daemon_capability_set`) resolves policy groups and denies so the D-03 shared check is not vacuous on the `nono agent launch` path; the daemon child gets an explicit env and cwd (no NULL `lpEnvironment`/`lpCurrentDirectory` inheritance), so D-15 applies there too.
- **D-21:** **Daemon argv: refuse non-representable.** The daemon wire protocol stays `Vec<String>`; an argument not representable as UTF-8 on the daemon path fails closed with a clear error. Direct and supervised paths stay lossless per D-14.
- **D-22:** **Planner defaults for the remaining research open questions** (more-restrictive choice in each case; operator may override at plan review):
  - An explicit user file grant that EXACTLY equals a deny path refuses to start (consistent with D-05), instead of being silently dropped by `remove_exact_file_caps_for_paths`. Policy-group-originated exact matches keep today's drop behaviour.
  - A directory grant equal to a deny path is flagged as deny-within-allow (F-6).
  - On macOS the shared glob parser expands and emits Seatbelt deny rules for existing matches; a full Seatbelt regex port is deferred.
  - Case folding is ASCII-insensitive after canonicalizing both sides; no new `windows-sys` feature.
  - Deny data-model shape (single `DenySet` vs parallel field) is planner discretion, owned by one plan and imported by the rest.
- **D-23:** **D-04 finding recorded for the operator, not fixed:** read-deny outside every allow is enforced only on the AppContainer arms (daemon AppContainer, `BrokerLaunchNoPty`); `BrokerLaunch` (PTY), `WriteRestricted`, `LowIlPrimary` bound writes only. `docs/cli/internals/security-boundary.mdx:81-87` over-claims for reads. Phase 126 writes `126-D04-FINDING.md`; the doc fix is a follow-up after an optional live AppContainer probe.

</post_research_decisions>

---

*Phase: 126-path-semantics-adaptations*
*Context gathered: 2026-10-20*
