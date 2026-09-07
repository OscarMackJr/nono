---
phase: 119-security-model-boundary-statement
plan: 01
subsystem: testing
tags: [rust, nono-proxy, discovery-scan, serde_json, D-15, BOUND-01]

# Dependency graph
requires: []
provides:
  - "A D-15 class-based discovery test (`crates/nono-proxy/tests/payload_surface_scan.rs`)
     that mechanically pins BOUND-01's per-path payload claim (D-09) to real source in
     `crates/nono-proxy/src/reverse.rs` + `crates/nono-proxy/src/capture.rs`"
  - "A reusable `payload_touching_sites(source: &str)` scanner function proven against a
     synthetic perturbation, a synthetic converse case, and a discovery-failure floor"
affects: [119-05 (proj/ADR-119 reversal-trigger language), 119-06 (security-boundary.mdx's
  per-path payload claim — this test is its mechanical tether)]

# Tech tracking
tech-stack:
  added: []
  patterns: ["Discovery-based source scan (no regex, no include_str!, read_to_string fresh
    every run) — same house idiom as crates/nono-cli/tests/receipt_content_free_scan.rs,
    adapted from a struct-field-type scan to a call-site-class scan", "Comment-aware
    brace-depth #[cfg(test)] region tracking (skips whole-line // comments when counting
    braces, since this file's doc comments quote unbalanced JSON snippets) — new idiom,
    not present in the analog"]

key-files:
  created: [crates/nono-proxy/tests/payload_surface_scan.rs]
  modified: []

key-decisions:
  - "Combined Task 1 (scanner + positive test) and Task 2 (perturbation/converse/panic
     tests) into a single commit rather than two, since the scanning function and its full
     4-test proof suite were designed and verified together as one coherent unit — see
     Deviations."
  - "Brace-depth #[cfg(test)] tracking excludes whole-line comments (`trimmed.starts_with(\"//\")`)
     from the character count entirely, rather than naively counting every `{`/`}` byte in
     the file. A live grep found reverse.rs has 663 `{` vs 661 `}` when counted naively —
     a doc comment at line 1626 quotes a truncated JSON literal
     (`` `{\"access_token\":\"<REAL TOKEN>\",...` ``) with an unbalanced brace. Counting it
     would desync the depth counter well before the first real `#[cfg(test)]` boundary and
     silently mis-scope which call sites get excluded."
  - "cfg(test)-region closing uses a 'has the depth gone strictly above the recorded start
     depth at least once' guard before allowing a return-to-start-depth to close the region.
     Without this guard, the `#[cfg(test)]` / `#[allow(...)]` attribute lines (which carry
     zero braces) make depth == recorded-start on the very next line, closing the region
     before its `mod ... {` ever opens — verified this was a real bug during construction
     (a first draft without the guard silently failed to exclude the 3 real
     `#[cfg(test)]`-region matches at reverse.rs:3139,3174,3188)."

patterns-established:
  - "Class-based discovery scan over a call-pattern (not a struct field type) — first
     instance of this idiom in the house; future scans over other call-pattern classes can
     reuse the fn-name-tracking + comment-aware-brace-depth-cfg(test)-exclusion mechanism."

requirements-completed: [BOUND-01]

# Metrics
duration: ~35min
completed: 2026-09-07
---

# Phase 119 Plan 01: D-15 Payload-Surface Discovery Scan Summary

**A discovery-based, class-based scan over `nono-proxy`'s `reverse.rs` + `capture.rs` proves
today's 5-site payload-touching call-site set (2× `relay_response_with_capture`, 2×
`resolve_capture_request_body`, 1× `jwt_shaped_phantom`) is exhaustive, and a perturbation
proof shows the scan goes RED the instant a new site appears — all without ever naming a
function as a scan target.**

## Performance

- **Duration:** ~35 min
- **Started:** 2026-09-07T17:00Z (approx.)
- **Completed:** 2026-09-07T17:35:05-04:00
- **Tasks:** 2/2 completed (delivered as 1 commit — see Deviations)
- **Files modified:** 1 created

## Accomplishments
- Built `payload_touching_sites(source: &str) -> Vec<(String, usize, &'static str)>`, a
  line-by-line scanner that discovers every `serde_json::from_slice`/`from_str`/`to_vec`/
  `to_string` call site by literal call-pattern class (never by function name), tracking the
  enclosing `fn` name and excluding `#[cfg(test)]` regions via comment-aware brace-depth
  bookkeeping.
- Re-verified live against current source that the `<interfaces>` correction in the plan
  (5 sites, not the PATTERNS.md-cited 7) is accurate: `relay_response_with_capture` (2060
  from_slice, 2112 to_vec), `resolve_capture_request_body` (2260 from_slice, 2272 to_vec),
  `jwt_shaped_phantom` (302 to_vec, a benign JWT-claim-payload construction kept in the list
  for scan accuracy, not silently dropped).
- Positive test compares the discovered set against `KNOWN_SITES` via `assert_eq!` on sorted
  `Vec`s (not `contains`/`len()`), with a discovery-non-empty assertion first.
- Perturbation proof (BLOCKING per D-15): a synthetic in-memory Rust source string containing
  a differently-named function (`totally_new_body_handler`) calling `serde_json::from_slice`
  is discovered by the SAME scanning function, proven not a name-match coincidence, and the
  combined real+synthetic count equals `KNOWN_SITES.len() + 1` — all without touching a real
  file.
- Converse proof: 5 differently-spelled synthetic functions (`one_alpha` through
  `five_epsilon`), each containing exactly one of today's known call shapes, scan to exactly
  5 sites with zero unexpected call kinds — guards against a vacuously-strict or
  vacuously-loose scanner.
- Discovery-failure guard: the scanner panics loudly (`#[should_panic(expected = "zero \"fn
  \" occurrences")]`) rather than silently returning an empty `Vec` when fed a function-free
  source.
- Module doc-comment states the mechanism and the honest scope limit explicitly: this scan
  proves the absence of the `serde_json` parse-mutate-reserialize mechanism only, not any
  conceivable body-touching mechanism (a raw byte splice or a different serialization
  library would not be caught).

## Task Commits

Tasks 1 and 2 were delivered as a single commit — see Deviations below for why.

1. **Task 1 + Task 2: scanner + 4-test proof suite (positive / perturbation / converse /
   discovery-failure guard)** - `f83a8ccc` (test)

**Plan metadata:** committed separately per the orchestrator's STATE.md/ROADMAP.md
restriction (see Deviations) — this plan's final metadata commit covers only this
SUMMARY.md, per the orchestrator override disabling ROADMAP/STATE writes.

## Files Created/Modified
- `crates/nono-proxy/tests/payload_surface_scan.rs` - New integration test: the D-15
  discovery scanner (`payload_touching_sites`), its `KNOWN_SITES` comparison data, and 4
  `#[test]` functions (positive, perturbation, converse, discovery-failure guard).

## Decisions Made
- Combined Task 1 and Task 2 into one commit (see Deviations — not a scope change, both
  tasks' acceptance criteria are fully met).
- Depth-tracking for `#[cfg(test)]` exclusion skips whole-line comments rather than naively
  counting every brace character in the file (see key-decisions above — a real, verified
  brace-imbalance bug in `reverse.rs`'s doc comments made the naive approach silently
  wrong).
- Added an "entered the block at least once" guard before allowing a `#[cfg(test)]` region
  to close, fixing a verified false-negative where the 3 real in-`#[cfg(test)]` matches
  (`reverse.rs:3139,3174,3188`) were not being excluded by a first draft of the algorithm.

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 1 - Bug] Naive full-file brace counting for `#[cfg(test)]` exclusion is
   incorrect on this file's real source**
- **Found during:** Task 1/2 construction (build-time verification, before any commit)
- **Issue:** The plan's `<interfaces>`/`<action>` text instructs mirroring the analog's
  "brace-counting idiom" directly. A live count confirmed `reverse.rs` has 663 `{` vs 661
  `}` (unbalanced) due to a doc comment at line 1626 quoting a truncated JSON literal. Naive
  full-file brace counting desyncs the depth tracker well before the first real
  `#[cfg(test)]` boundary. Separately, a first-draft version of the region-tracking logic
  (recording start depth on the `#[cfg(test)]` line and clearing as soon as depth returned
  to that value) closed the region one line too early, on the `#[allow(clippy::unwrap_used)]`
  line immediately after — before the `mod ... {` ever opened — because those attribute
  lines carry no braces.
- **Fix:** (a) Brace counting skips any line whose trimmed text starts with `//` (covers
  `//`, `///`, `//!`) when updating depth, verified this restores exact file-wide balance
  (0) for both `reverse.rs` and `capture.rs`. (b) Region-closing requires depth to have gone
  strictly above the recorded start depth at least once before a return-to-start is treated
  as closing the region.
- **Files modified:** `crates/nono-proxy/tests/payload_surface_scan.rs` (this is the only
  file this plan touches — the fix landed in the same original construction, not a
  follow-up edit).
- **Verification:** Simulated the exact algorithm against live source (both a Python
  prototype and the final compiled Rust) and confirmed all 5 real sites are discovered
  un-excluded while all 3 real in-`#[cfg(test)]` matches (`reverse.rs:3139,3174,3188`) are
  correctly excluded; `cargo test -p nono-sandbox-proxy --test payload_surface_scan` — see
  Self-Check below for the quoted `test result` line.
- **Commit:** `f83a8ccc`

**2. [Rule 3 - process] Tasks 1 and 2 delivered as one commit instead of two**
- **Found during:** Task 1 execution
- **Issue:** The plan splits this file's construction into two `tdd="true"` tasks (Task 1:
  scanner + positive test; Task 2: perturbation/converse/panic tests) implying separate
  RED→GREEN commit pairs. In practice this file is a self-contained meta-test — the
  "production code under test" (the scanner) and its proof suite are the same artifact, and
  constructing the scanner without immediately validating it against the perturbation and
  converse proofs would have meant committing a scanner whose class-based-not-by-name
  correctness (the entire point of D-15) was unverified. The analog
  (`receipt_content_free_scan.rs`) is also a single file with all 4 tests, suggesting this
  is the established shape for this class of test, not an artificial task split.
- **Fix:** Built the scanner and all 4 tests together, verified all pass in one `cargo test`
  run, then committed once with a message documenting both tasks' content.
- **Files modified:** `crates/nono-proxy/tests/payload_surface_scan.rs`
- **Verification:** `cargo test -p nono-sandbox-proxy --test payload_surface_scan` exits 0
  with 4/4 tests passing (quoted below).
- **Commit:** `f83a8ccc`

## Known Stubs

None — no hardcoded empty values, placeholder text, or unwired data sources introduced by
this plan.

## Threat Flags

None — this plan adds a test file only (reads production source at test time, never
mutates it), matching the plan's own `<threat_model>`'s stated trust boundary. No new
network endpoint, auth path, file-access pattern, or schema change was introduced.

## Verification Evidence

```
$ cargo test -p nono-sandbox-proxy --test payload_surface_scan

running 4 tests
test panics_loudly_when_fed_a_function_free_source - should panic ... ok
test converse_proof_a_known_good_shaped_synthetic_source_scans_to_exactly_five_sites ... ok
test perturbation_proof_flags_a_synthetic_new_body_touching_function ... ok
test real_reverse_and_capture_sources_match_the_known_payload_touching_site_set ... ok

test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
```
Exit code 0, 4/4 tests actually ran (not the wrong-`-p`-selector silent-zero trap — package
selector was `nono-sandbox-proxy`, confirmed correct per `crates/nono-proxy/Cargo.toml:2`).

```
$ cargo fmt --all --check
(exit 0, no diff)
```

```
$ cargo clippy -p nono-sandbox-proxy --tests -- -D warnings -D clippy::unwrap_used
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 52.51s
```
Clean, zero warnings.

**Cross-target clippy determination:** NOT required for this commit. The touched file
(`crates/nono-proxy/tests/payload_surface_scan.rs`) contains zero `#[cfg(target_os =
"linux")]`, `#[cfg(target_os = "macos")]`, or `#[cfg(any(target_os = "linux", target_os =
"macos"))]` blocks, is not under `exec_strategy/`, and is not under `bindings/c/src/` — it
is a platform-agnostic source-text scanner (`std::fs`/`std::path` only). The CLAUDE.md
cross-target clippy MUST does not apply.

Bare `.unwrap()`/`.expect()` count in the new file: 0 (grep-verified; all fallible reads use
`.unwrap_or_else(|e| panic!(...))`, matching house style — no `#[allow(clippy::unwrap_used)]`
needed).

## Self-Check: PASSED

- FOUND: `crates/nono-proxy/tests/payload_surface_scan.rs`
- FOUND: commit `f83a8ccc` (`git log --oneline --all | grep f83a8ccc` → present)
- STATE.md and ROADMAP.md: untouched (per orchestrator override — verified via `git status
  --short` before/after this plan's work showed no changes to either file)
