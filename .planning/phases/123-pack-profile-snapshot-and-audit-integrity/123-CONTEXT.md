# Phase 123: Pack, Profile, Snapshot, and Audit Integrity - Context

**Gathered:** 2026-10-17
**Status:** Ready for planning

<domain>
## Phase Boundary

This phase makes path-shaped and parse-shaped inputs fail closed, and makes the audit and approval ordering guarantees hold:

- **Pack store containment (INTEG-01, #1896).** `nono pull ../..` and every other traversal form is rejected. The install directory is proven to sit inside the package store.
- **Dir-size honesty (INTEG-02, #1862).** `calculate_dir_size` no longer returns a silently low number, and it survives link cycles.
- **Snapshot walk containment (INTEG-03, #1493, plus #1536 for `extends`).** The undo/snapshot walker never leaves the tracked root through a symlink, a junction, or any other reparse point.
- **Audit-before-act and finalization exit code (INTEG-04, #2010, #1596, plus #1804).** The audit record is written before the audited action. A failed ledger append yields a distinct non-zero exit code.
- **Audit wire-shape golden vectors (INTEG-05, #1603).** Golden vectors fail when any `AuditEventPayload` variant changes shape, including fork-added variants such as `PolicyOverrideApplied`.
- **The rest of the INTEG-06 batch.** Each PR gets a recorded disposition: #1533, #1536, #1571, #1607, #1931, #1804, #1819, #1508, #1917, #1692, #1702, #1703, #1749, #1801.

The requirements are INTEG-01..06 in `.planning/REQUIREMENTS.md`. The success criteria are in the Phase 123 block of `.planning/ROADMAP.md`. Phases 125 (audit ordering) and 126 depend on this phase.

</domain>

<decisions>
## Implementation Decisions

### Carried forward (already decided; do not re-ask)
- **D-01:** The Phase 122 D-04 process rules apply unchanged:
  - Every new test is RED on the pre-change fork, and gets a perturbation proof.
  - Perturbation runs are sequential. Nothing edits `crates/` while one is running.
  - Cfg-gated Unix code gets cross-target clippy on both targets (`cross` for linux-gnu; `cargo-zigbuild` for darwin with `SDKROOT` unset).
  - Every test selector must run at least one test. The real package names are `nono-sandbox`, `nono-sandbox-proxy` and `nono-sandbox-cli` (use `--bin nono`).
  - `.planning/` text describes only the fork's behaviour.
  - Never run the `gsd-sdk` STATE/ROADMAP writers.
- **D-02:** A malformed security-relevant entry is a fatal error that names the entry (Phase 122 D-06, CLAUDE.md "configuration load failures must be fatal").
- **D-03:** The Phase 122 hostname grammar is final: `host`, `*.domain` and `[v6]`, with `:port` on deny entries only. This phase does not reopen it (see D-14).

### Pack name grammar and containment (INTEG-01, #1896)
- **D-04:** **Windows-safe component grammar, on every platform.** In addition to the existing character set (`[A-Za-z0-9._-]`), `validate_package_component` rejects:
  - `.` and `..`;
  - a leading dot;
  - a trailing dot or trailing space;
  - Windows reserved device names (CON, NUL, AUX, PRN, COM1-9, LPT1-9), case-insensitive, including when followed by an extension (`nul.txt`).

  A pack name means the same thing on every OS.
- **D-05:** **Two checks, defense in depth.**
  - The grammar rejects bad names up front.
  - `package_install_dir`, or one shared helper that every install, remove or update path uses, also proves containment. It does this by comparing `Path::starts_with` components of the joined install dir against the canonicalized store root. Never a string prefix.

  The check must hold even when the store root is itself a link or junction.
- **D-06:** **An already-installed pack with a now-invalid name fails closed when used.** Loading it, updating it, or resolving a profile from it errors and names the pack and the rule. Removing the pack stays possible, so the user can clean up. Nothing is auto-deleted or quarantined.

### Audit failure semantics (INTEG-04, #2010, #1596, #1804)
- **D-07:** **Audit before act, fail closed.** If the audit record of an approval-backend decision cannot be written *before* the file operation, the operation is denied. The child sees a denial, and the supervisor reports the audit-write failure. An action that cannot be audited does not happen.
- **D-08:** **Dedicated finalization-failure exit code.** Adopt #1596's `FINALIZATION_FAILURE_EXIT_CODE` / `FinalizeOutcome` wiring.
  - The researcher confirms the numeric value. It must not collide with the fork's existing exit codes, or with Windows child exit codes such as NTSTATUS-style values.
  - The code is documented.
  - A stderr line states that the session is unrecorded.
- **D-09:** **Precedence: the child's own exit code wins when it is non-zero.**
  - The finalization code is used only when the child succeeded.
  - If both failed, nono returns the child's code and still prints the loud "audit finalization failed, session unrecorded" stderr line.
  - This matches #1804 (a save-prompt failure must not override the child's exit code).

### Links and reparse points (INTEG-02, INTEG-03, #1536)
- **D-10:** **Every reparse point is "do not traverse".** On Windows, the snapshot/undo walker does not descend into, or read through, any entry with `FILE_ATTRIBUTE_REPARSE_POINT`. That includes symlinks, junctions, mount points, OneDrive/cloud placeholders and dedup files. Unix applies the symlink equivalent.
  - The scout found that the walker uses `follow_links(false)` but then calls `path.is_file()`, which follows links (`crates/nono/src/undo/snapshot.rs:397-414`, `:765`, `:837`). The researcher must check every type test in the walk.
  - The researcher must also verify how `walkdir` and std classify junctions on Windows. Do not assume they report as symlinks.
- **D-11:** **Record the link, not its target.** A link or reparse point inside the tracked root is captured as a link entry (the path plus the target string, or a "reparse point, not captured" marker). Restore/undo then does not silently lose a link the agent deleted. The walker never reads through it. A debug-level trace is fine; a per-link user warning is not wanted.
- **D-12:** **`calculate_dir_size` returns a counted-unreadable result.**
  - It returns the size plus a count of unreadable entries, does not follow links (cycle-safe), and no longer uses `filter_map(|e| e.ok())`.
  - Size-based retention (`audit cleanup`, including #1819's `--max-total-size`) treats a non-zero unreadable count as "size unknown". It never deletes on an under-count, and it reports the count to the user.
  - One locked file must not block all cleanup with a hard error.
- **D-13:** **#1536 (symlinked parent `extends`) is ADAPTED to the same rule.** Resolving a profile's `extends` parent handles Windows junctions and reparse points as well as symlinks. It must never resolve outside the allowed profile roots.

### Globs and Windows variable form (INTEG-06: #1692, #1749)
- **D-14:** **#1692: absorb the env-var half only.**
  - Absorb multi-wildcard glob patterns for env-var allow/deny lists.
  - The hostname half is recorded as SKIP (or ADAPT-declined), with the reason: the Phase 122 grammar (D-03) stands, so mid-label or multi-wildcard hostname globs stay a fatal error.
  - The env-var glob syntax must still treat a malformed pattern as fatal (D-02).
- **D-15:** **#1749: `$WORKDIR` / `$HOME` on every platform.**
  - Session-hook script paths use one portable syntax.
  - On Windows, `$HOME` resolves to the fork's validated user-profile directory. It is never trusted raw from the environment (CLAUDE.md: validate env vars).
  - `%VAR%` is NOT expanded. It stays literal, so the path fails to resolve, which is fail closed.
  - Record this as the INTEG-06 "Windows variable-form decision".

### Remaining INTEG-06 PRs
- **D-16:** The remaining PRs default to **ABSORB after a confirming symbol-level read**: #1533, #1571, #1607, #1931, #1804, #1819, #1508, #1917, #1702, #1703, #1801.
  - This is the same rule as Phase 122 D-18.
  - A disposition can change on evidence.
  - A per-PR table records each one with symbol-level confidence ("the files exist" is not "the symbols exist").
- **D-17:** **#1917 extends the existing scrub policy** (`crates/nono/src/scrub.rs`, `ScrubPolicyDiff` in `crates/nono/src/audit.rs`). It does not add a parallel `RedactionConfig`.

### Claude's Discretion
- **INTEG-05 golden vectors:** the fixture location (likely `crates/nono/tests/fixtures/` next to the `sigstore_golden` fixtures, or an in-module test), the serialization format, and how vectors are regenerated. Hard requirements:
  - every `AuditEventPayload` variant, fork-added ones included, has a vector;
  - adding a variant without a vector fails a test (for example, an exhaustive match or a variant count);
  - a perturbation proof shows that a shape change goes red.
- How the plans are split and in what waves, within the D-01 rules.
- The exact error wording, provided it names the entry or pack and the rule that failed.

</decisions>

<canonical_refs>
## Canonical References

**Downstream agents MUST read these before planning or implementing.**

### Scope and requirements
- `.planning/REQUIREMENTS.md` — INTEG-01..06 (lines ~245-250)
- `.planning/ROADMAP.md` — Phase 123 block: goal, success criteria, dependents 125/126
- `.planning/quick/261014-jtz-upstream-v0-80-feature-review-and-window/261014-jtz-UPST13-FEATURE-REVIEW.md` — the per-PR rows for every Phase 123 PR (lines ~88-155), the P1/P2 risk table (~357-364), and the Phase 123 Windows notes (~422-426)

### Prior-phase rules carried forward
- `.planning/phases/122-network-filter-credential-route-hardening/122-CONTEXT.md` — D-04 process rules, D-06 fatal-entry rule, D-11..D-13 hostname grammar (the reason #1692's hostname half is declined)
- `.planning/phases/122-network-filter-credential-route-hardening/122-NETH05-DISPOSITIONS.md` — the per-PR disposition table format to reuse for INTEG-06
- `.planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md` — the perturbation evidence format to reuse
- `.planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-UPST13-DISPOSITION.md` — Phase 121 dispositions and pack-trust (`verify_pack_trust`) context

### Project rules
- `CLAUDE.md` — Path Security (component comparison, canonicalize, TOCTOU), Fail Secure, env-var validation, cross-target clippy MUST

</canonical_refs>

<code_context>
## Existing Code Insights

### Reusable Assets
- `crates/nono-cli/src/package.rs:302` `validate_package_component`: tighten it per D-04.
- `crates/nono-cli/src/package.rs:319-327` `package_store_dir` / `package_install_dir`: put the containment check here (D-05).
- `crates/nono-cli/src/package_cmd.rs`: the remove paths (`remove_external_artifacts`, `remove_all_profile_symlinks_for_package`) must keep working for packs with invalid names (D-06), and must also be containment-checked.
- `crates/nono-cli/src/audit_session.rs:342` `calculate_dir_size`: currently swallows errors (`filter_map(|e| e.ok())`).
- `crates/nono/src/undo/snapshot.rs`: `WalkDir::new(tracked).follow_links(false)` at :397, :765 and :837, each followed by `path.is_file()` (which follows links). `fs::symlink_metadata` is already used at :631 and :676.
- `crates/nono/src/audit.rs:67` `AuditEventPayload` (with `PolicyOverrideApplied` at :126), `:617` `append_event`, `:876` `append_session_to_ledger_file`. The core already errors on bad ledger lines (around :895 and :974).
- `crates/nono/src/scrub.rs`, plus `ScrubPolicyDiff` in audit.rs: the base for #1917.
- `crates/nono-cli/src/hook_runtime.rs` and `hook_runtime_windows.rs`: the session-hook path expansion site for #1749.
- `crates/nono/tests/fixtures/` and `crates/nono/tests/sigstore_golden.rs`: the existing golden-fixture pattern from Phase 122.

### Established Patterns
- Error type `NonoError::PackageInstall(...)` for pack errors; `ConfigParse` for profile/config grammar.
- The audit stack lives in the core (ADR-86). The CLI owns the exit-code and UX wiring.

### Integration Points
- Exit-code wiring: the finalization path in `launch_runtime.rs` / `execution_runtime.rs` and the Windows `exec_strategy_windows/mod.rs` (:1218-1248).
- The approval-backend decision site (supervisor) for #2010's audit-before-act ordering. Phase 125 builds on this.

</code_context>

<specifics>
## Specific Ideas

- `nono pull ../..` is the literal success-criterion input. Also test the encoded and Windows forms: `..\..`, `nul`, `foo.`, `.hidden`.
- A finalization-failure test must show three things: the child exits 0, the append fails, and nono returns the dedicated code. With a child that exits 3 and an append that fails, nono returns 3 and prints the stderr line.

</specifics>

<deferred>
## Deferred Ideas

- Glob patterns in hostname allow/deny lists (#1692 hostname half): declined. A future change would need to reopen the Phase 122 grammar deliberately, as its own phase.
- `%VAR%` expansion in Windows session-hook paths: declined for portability. Revisit only on user demand.

</deferred>

---

*Phase: 123-pack-profile-snapshot-and-audit-integrity*
*Context gathered: 2026-10-17*
