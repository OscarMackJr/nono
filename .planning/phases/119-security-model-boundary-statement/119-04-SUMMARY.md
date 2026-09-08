---
phase: 119-security-model-boundary-statement
plan: 04
subsystem: cli-output
tags: [windows, linux, macos, cli, security-boundary, D-04, BOUND-01, cross-target-clippy]

# Dependency graph
requires: []
provides:
  - "One durable product-to-docs pointer (D-04): print_banner now names
     https://nono.sh/docs/cli/internals/security-boundary on every non-silent
     nono run/shell/wrap/setup invocation, on every platform"
  - "Subprocess-capture regression test pinning the pointer's exact text and
     its absence under --silent (crates/nono-cli/tests/boundary_pointer_banner.rs)"
affects: [119-06 (the security-boundary.mdx page this pointer names does not
  exist yet — created by Plan 119-06 in Wave 3)]

# Tech tracking
tech-stack:
  added: []
  patterns: ["Static-string public-URL banner line, matching the existing
    https://nono.sh/docs/<nav-page-path> convention already used for the
    WSL2 degraded-kernel hint at output.rs:875", "Subprocess-capture
    integration test reusing the exact env_vars.rs windows_run_executes_basic_command
    ownership-take + real-nono-run pattern"]

key-files:
  created: [crates/nono-cli/tests/boundary_pointer_banner.rs]
  modified: [crates/nono-cli/src/output.rs]

key-decisions:
  - "BOUND-01 is NOT flipped to Complete in REQUIREMENTS.md despite being
     this plan's tagged requirement. The requirement's full deliverable is
     the published docs page (Plan 119-06, Wave 3), which does not exist
     yet — this plan ships only the product-side pointer to it. Matches
     Plan 119-03's precedent (also tagged BOUND-01, also deliberately left
     Pending)."
  - "Docker Desktop's engine was stopped at task start (client-only `docker
     info`, no Server section). Per CLAUDE.md/the cross-target checklist, a
     stopped daemon is explicitly NOT a documented runner failure — started
     it (`Start-Process 'Docker Desktop.exe'`, ~150s to full readiness) and
     ran the real gate, rather than invoking PARTIAL->CI."

patterns-established: []

requirements-completed: []  # BOUND-01 deliberately NOT flipped — see key-decisions

# Metrics
duration: ~55min
completed: 2026-09-08
---

# Phase 119 Plan 04: D-04 Run-Banner Security-Boundary Pointer Summary

**`print_banner` now appends one static, content-free line — `security model & limits:
https://nono.sh/docs/cli/internals/security-boundary` — after the existing version line on
every non-silent `nono run`/`shell`/`wrap`/`setup` invocation, proven by a new subprocess-capture
test, with both mandatory cross-target clippy gates run live and GREEN.**

## Performance

- **Duration:** ~55 min (includes ~5 min starting a stopped Docker Desktop engine for the
  linux-gnu gate)
- **Started:** 2026-09-08 (approx.)
- **Completed:** 2026-09-08
- **Tasks:** 2/2 completed
- **Files modified:** 1 modified, 1 created

## Accomplishments

- Added the exact `eprintln!` block specified in the plan's `<interfaces>` to `print_banner`
  (`crates/nono-cli/src/output.rs`), immediately after the existing version-line `eprintln!` and
  before the function's closing brace. The `if silent { return; }` guard is unchanged and still
  precedes the new line — confirmed by the new negative test.
- The new line is a plain string literal — no interpolation, no session data — matching the
  existing public-URL convention already in this file (`output.rs:875`'s WSL2 hint) and the
  content-free discipline this codebase applies to receipts and security events.
- Verified live that the pointer text is consistent with 119-01's PER-PATH payload claim: the
  banner names only the docs page, it makes no payload-scope assertion of its own, so there is no
  flat "nono never sees payload" claim anywhere in this commit's code.
- Created `crates/nono-cli/tests/boundary_pointer_banner.rs` with a module doc-comment stating
  D-04's rationale (why the run banner, not `nono receipt verify` — cross-platform reachability,
  since `nono receipt verify` is Windows-only per `cmd_verify`'s `note_non_windows_platform()`
  early-return) and two `#[cfg(target_os = "windows")]` tests:
  - `boundary_pointer_appears_in_run_banner` — a real `nono run -- cmd /c echo hello` invocation's
    combined stdout+stderr contains the FULL pointer string (URL included).
  - `boundary_pointer_absent_under_silent` — the same invocation plus `--silent` does NOT contain
    the pointer, proving the early-return still works (a regression guard on Task 1).
  Both reuse the exact tempdir + `common::take_ownership_for_current_user` + real-`nono`-subprocess
  pattern from `env_vars.rs`'s `windows_run_executes_basic_command`, verbatim per the plan's
  `<interfaces>`.
- The module doc explicitly states the test is Windows-only-executed-this-session while the
  underlying `print_banner` code is NOT itself platform-gated (verified: no
  `#[cfg(target_os = ...)]` on `print_banner`, unlike the Landlock-only functions later in the
  same file) — no overclaiming of cross-platform test execution that did not happen.
- **Both mandatory cross-target clippy gates run live and GREEN**, quoted in full below (Docker
  Desktop's engine was stopped at task start; started it live rather than invoking the
  documented-failure PARTIAL→CI fallback, per the CLAUDE.md warning embedded in this plan's
  execution context).

## Task Commits

1. **Task 1: Add the banner pointer line** - `7039a23a` (feat)
2. **Task 2: Subprocess-capture test pinning the pointer text** - `09368027` (test)

## Files Created/Modified

- `crates/nono-cli/src/output.rs` - Added one static `eprintln!` line to `print_banner`, after
  the version line, before the closing brace.
- `crates/nono-cli/tests/boundary_pointer_banner.rs` - New integration test: 2 tests (positive
  full-text pin, negative `--silent` absence guard) plus a module doc-comment recording D-04's
  rationale and the test's Windows-only-this-session scope caveat.

## Decisions Made

- BOUND-01 left Pending in REQUIREMENTS.md (see `key-decisions` above) — this plan ships the
  code-side pointer only; the docs page BOUND-01 fully depends on lands in Plan 119-06.
- Started the stopped Docker Desktop engine rather than treating "daemon not running" as a
  documented runner failure eligible for PARTIAL→CI — per the cross-target checklist's explicit
  anti-pattern 5 and this plan's own embedded CLAUDE.md warning.

## Deviations from Plan

None — plan executed exactly as written. The only operational wrinkle (Docker Desktop's engine
being stopped) was resolved by starting it, which the plan's own gate runbook requires rather
than treating as an exception.

## Known Stubs

None — no hardcoded empty values, placeholder text, or unwired data sources introduced by this
plan. The pointer targets a page that does not exist yet (`docs/cli/internals/security-boundary.mdx`,
Plan 119-06's deliverable), but this is the plan's explicit, documented purpose (D-04: land the
pointer now so it is correct the day 119-06 publishes the page), not a stub.

## Threat Flags

None. This plan's own `<threat_model>` names exactly one threat (T-119-02, spoofing of a security
claim via the new pointer line) and dispositions it `mitigate`: the line is a static string with
no interpolation, pinned by an exact-text test, and points to a page whose own claims are
separately pinned elsewhere (119-01's discovery test, 119-06's future ADR-65 citation). No new
network endpoint, auth path, file-access pattern, or schema change was introduced.

## Verification Evidence

### Build
```
$ cargo build -p nono-sandbox-cli --bin nono
   Compiling nono-sandbox-cli v0.70.0 (C:\Users\OMack\Nono\crates\nono-cli)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 7.69s
```
(One pre-existing `LNK4078` linker warning from `tracing-etw`, unrelated to this change.)

### Cross-target clippy gate 1 — linux-gnu (via `cross`)
Docker Desktop's engine was stopped at task start (`docker info` returned client info only, no
`Server Version`). Started it live (`Start-Process 'C:\Program Files\Docker\Docker\Docker Desktop.exe'`,
confirmed running processes, then polled until `docker info` reported `Server Version: 29.7.2`,
~150s). This is the CLAUDE.md-mandated path — a stopped daemon is explicitly NOT a documented
runner failure eligible for PARTIAL→CI (checklist anti-pattern 5).

```
$ cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used
    Checking nono-sandbox v0.70.0 (/project/crates/nono)
    Checking sign-fixture v0.1.0 (/project/tools/sign-fixture)
    Checking nono-sandbox-proxy v0.70.0 (/project/crates/nono-proxy)
    Checking nono-ffi v0.70.0 (/project/bindings/c)
    Checking nono-shell-broker v0.70.0 (/project/crates/nono-shell-broker)
    Checking nono-sandbox-cli v0.70.0 (/project/crates/nono-cli)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1m 31s
```
Re-run to confirm the explicit exit code: `LINUX_EXIT=0` (13.54s on the warm Docker layer cache).

### Cross-target clippy gate 2 — apple-darwin (via `cargo-zigbuild`, `SDKROOT` unset)
```
$ unset SDKROOT
$ cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used
    Checking nono-sandbox-cli v0.70.0 (C:\Users\OMack\Nono\crates\nono-cli)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 13.49s
```
Re-run to confirm the explicit exit code: `DARWIN_EXIT=0` (0.77s, fully cached).

**Both gates required for this commit** because `crates/nono-cli/src/output.rs` carries
`#[cfg(target_os = "linux")]` blocks at lines 825, 897, 959, and 970 — per CLAUDE.md the
mandatory gate is FILE-scoped, not hunk-scoped, so a one-line banner edit far from those blocks
still requires both gates GREEN. Neither gate was defaulted to PARTIAL→CI; both ran as the real
local gate and both exited 0.

### Format check
```
$ cargo fmt --all -- --check
(exit 0, no diff) — run once after Task 1, once after Task 2, both clean.
```

### Test — Task 2's subprocess-capture suite
```
$ cargo test -p nono-sandbox-cli --test boundary_pointer_banner

running 2 tests
test boundary_pointer_absent_under_silent ... ok
test boundary_pointer_appears_in_run_banner ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 10.31s
```
Exit code 0, 2/2 tests actually ran (not the wrong-`-p`-selector silent-zero trap — package
selector was `nono-sandbox-cli`, matching `crates/nono-cli/Cargo.toml`'s real package name).

### Clippy — the new test file
```
$ cargo clippy -p nono-sandbox-cli --tests -- -D warnings -D clippy::unwrap_used
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 23.05s
```
Clean, zero warnings.

## Self-Check: PASSED

- FOUND: `crates/nono-cli/src/output.rs` (modified)
- FOUND: `crates/nono-cli/tests/boundary_pointer_banner.rs`
- FOUND: commit `7039a23a` (`git log --oneline --all | grep 7039a23a` → present)
- FOUND: commit `09368027` (`git log --oneline --all | grep 09368027` → present)
- STATE.md: hand-edited only (no `gsd-sdk query state.*` writer invoked); `git diff --numstat
  .planning/STATE.md` scoped to the expected lines; `grep '^parallel_milestone'
  .planning/STATE.md` still returns 3 lines.
- ROADMAP.md: hand-edited only; `git diff --numstat .planning/ROADMAP.md` scoped to the expected
  3-line change (checkbox flip + two progress-line updates).
- REQUIREMENTS.md: untouched (BOUND-01 deliberately left Pending — see Decisions Made).
