# Phase 119: Security-Model Boundary Statement + State-of-the-Art Decision Log - Pattern Map

**Mapped:** 2026-09-07
**Files analyzed:** 9 (5 new, 4 modified)
**Analogs found:** 9 / 9

## File Classification

| New/Modified File | Role | Data Flow | Closest Analog | Match Quality |
|---|---|---|---|---|
| `docs/cli/internals/security-boundary.mdx` | docs page | request-response (static content) | `docs/cli/internals/security-model.mdx` | exact (same doc group, same audience) |
| `proj/ADR-119-windows-technique-decision-log.md` | ADR / decision record | batch (prose, no runtime) | `proj/ADR-116-tool-sandbox-disposition.md` | exact (same shape mandated by D-07) |
| `crates/nono-proxy/tests/payload_surface_scan.rs` | test (discovery/source-scan) | transform (source text → call-site list → assertion) | `crates/nono-cli/tests/receipt_content_free_scan.rs` | exact (same idiom, different crate/property) |
| `crates/nono-cli/examples/ppl_supervisor_probe.rs` | utility / probe binary | event-driven (one-shot OS-call measurement) | `crates/nono-cli/examples/spike_wfp_appcontainer.rs` | exact (same "throwaway spike example" shape) |
| test asserting D-04 banner pointer text | test (subprocess-capture) | request-response | `crates/nono-cli/tests/env_vars.rs` (`combined_output` + `CARGO_BIN_EXE_nono`) | role-match (no true analog exists — see "No Analog Found") |
| `docs/cli/internals/security-model.mdx` (modify) | docs page | request-response (static content) | itself (edit in place) | n/a |
| `docs/cli/development/windows-security-model.mdx` (modify) | docs page | request-response (static content) | itself (edit in place) | n/a |
| `docs/docs.json` (modify) | config / nav manifest | CRUD (array insert) | itself (edit in place) | n/a |
| `crates/nono-cli/src/output.rs` (modify — `print_banner`) | CLI output / UX | request-response (stderr write) | itself (edit in place); testability precedent from `dry_run_command_line`/`render_diagnostic_footer` (string-returning helpers) | partial (see "No Analog Found" note on testability) |

## Pattern Assignments

### `crates/nono-proxy/tests/payload_surface_scan.rs` (test, discovery/perturbation)

**Analog:** `crates/nono-cli/tests/receipt_content_free_scan.rs` (257 lines, read in full)

This is the highest-value analog in the phase. The file is small enough that the whole shape is
reproducible from the excerpts below — the planner should not need to re-open the analog.

**Module doc-comment framing** (lines 1-31): states the mechanism up front — "discovery-based …
scan," "parses the struct fresh, on every run, never hardcoding its shape," "no `regex`, no
`include_str!`," and enumerates the three-plus-one test shape (positive / perturbation / converse /
discovery-failure guard). `payload_surface_scan.rs`'s own doc-comment should mirror this shape,
substituting "field-type allowlist over one struct" with "call-site class over two files."

**Path/source-loading helpers** (lines 33-67, verbatim):
```rust
use std::path::PathBuf;

/// `crates/nono-cli` — the crate this integration test belongs to.
fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The workspace root (`crates/nono-cli/../..`), same derivation as
/// `layer_registry_selfcheck.rs::workspace_root`.
fn workspace_root() -> PathBuf {
    manifest_dir()
        .parent()
        .unwrap_or_else(|| panic!("CARGO_MANIFEST_DIR {} has no parent", manifest_dir().display()))
        .parent()
        .unwrap_or_else(|| {
            panic!(
                "CARGO_MANIFEST_DIR {} has no grandparent (expected crates/nono-cli under a workspace root)",
                manifest_dir().display()
            )
        })
        .to_path_buf()
}

/// Reads `crates/nono/src/receipt.rs` fresh on every test run — never
/// `include_str!`, which would compile the scanned text into the test
/// binary and defeat "discovers, never assumes".
fn read_receipt_source() -> String {
    let path = workspace_root()
        .join("crates")
        .join("nono")
        .join("src")
        .join("receipt.rs");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}
```

**⚠ What does NOT transfer, and how to simplify it for `nono-proxy`:** `receipt_content_free_scan.rs`
lives in `nono-cli/tests/` but reads a file that belongs to a *different* crate
(`nono/src/receipt.rs`), so it must walk `CARGO_MANIFEST_DIR` up two levels to the workspace root
before descending back into `crates/nono/src/`. `payload_surface_scan.rs` lives in
`nono-proxy/tests/` and reads files that belong to **its own** crate
(`nono-proxy/src/reverse.rs`, `nono-proxy/src/capture.rs`). `CARGO_MANIFEST_DIR` for a `nono-proxy`
integration test **is already** `crates/nono-proxy` — no `workspace_root()`/`.parent().parent()`
climb is needed at all. The read helpers simplify to:
```rust
fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}
fn read_reverse_source() -> String {
    let path = manifest_dir().join("src").join("reverse.rs");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}
fn read_capture_source() -> String {
    let path = manifest_dir().join("src").join("capture.rs");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}
```
Do not port the `workspace_root()` function at all — it would be dead code in this crate (the
`layer_registry_meta_test.rs`/`layer_registry_selfcheck.rs` cross-crate pattern RESEARCH.md
mentions is for the harder case this test does not have).

**The parsing/classification core** (lines 69-130 of the analog, adapt the *shape*, not the
property): the analog's `field_types_in_struct` locates one marker string
(`pub struct <name> {`), then walks byte-by-byte counting `{`/`}` depth to find the matching close,
then splits `body.lines()` on `:` after stripping a `pub ` prefix. For `payload_surface_scan.rs` the
marker/scan target is different (a *call expression* inside a function body, not a struct field
list), so the walking mechanism should be: locate every `fn ` definition (or just scan the whole
file text line-by-line, tracking the current enclosing `fn` name via a simple "last `fn <name>`
seen" cursor — no need to bracket-match a whole struct body), and for each line, check with
`.contains("serde_json::from_slice") || .contains("serde_json::from_str") ||
.contains("serde_json::to_vec") || .contains("serde_json::to_string")`. Record
`(enclosing_fn_name, line_no, matched_call_kind)`. Skip any line that falls inside a `#[cfg(test)]`
region — the analog doesn't need this (its target struct has no test-cfg neighbors) but D-15
explicitly requires excluding `#[cfg(test)]` modules, so track a `saw_cfg_test` boolean that flips
true on a line matching `#[cfg(test)]` and resets on the next top-level `}` at column 0 (or, more
simply per the house "no regex" convention: track brace depth from the point `#[cfg(test)]` is seen
and stop excluding once that depth returns to the pre-`#[cfg(test)]` depth — mirror the analog's own
brace-counting idiom for this, don't invent a new one).

**Panic-on-empty discipline** (lines 79-113, the doc-comment above `field_types_in_struct` plus its
body): "Panics with a descriptive message — never silently returns an empty `Vec` — if
`struct_name`'s definition cannot be located." Port this discipline literally: the new parser must
`panic!` if it cannot even find `mod reverse` / `mod capture` shaped content, or more simply, must
assert `!sites.is_empty()` immediately after parsing in every positive test (see the analog's own
`enforcement_receipt_current_shape_passes_the_type_allowlist_scan`, lines 182-195, which asserts
`!fields.is_empty()` *before* asserting the classification — copy this exact two-step assertion
order: discovery-non-empty first, property-holds second).

**Allow-list-as-data, not allow-list-as-target** (lines 144-180): the analog defines
`ALLOWED_TYPES: &[&str]` as the set of types a field is permitted to have, and a `classify_fields`
function that returns *violations* (the complement), never the reverse. Port this shape directly:
define the **today-known-good site set** as data (e.g. a `const KNOWN_SITES: &[(&str, &str)] =
&[("relay_response_with_capture", "from_slice"), ("relay_response_with_capture", "to_vec"),
("resolve_capture_request_body", "from_slice"), ("resolve_capture_request_body", "to_vec"),
("rewrite_response_fields", <n/a — capture.rs operates on already-parsed Value, so it won't match
the from_slice/to_vec scan at all — see Pitfall 3 below>), ...]`), and the positive test asserts the
*discovered* set equals exactly this known set (`assert_eq!` on a sorted `Vec`, not
`contains`/`len()` alone) — this is the "list of line numbers/call-site identities the scan
discovered, compared for an unexpected NEW entry" shape RESEARCH.md's Pitfall 3 prescribes, and it
differs from the analog's `ALLOWED_TYPES` (a type allowlist) only in what's being compared, not in
mechanism.

**The three-plus-one test suite** (lines 182-256, full):
```rust
#[test]
fn enforcement_receipt_current_shape_passes_the_type_allowlist_scan() {
    let source = read_receipt_source();
    let fields = field_types_in_struct(&source, "EnforcementReceipt");
    assert!(!fields.is_empty(), "parser found zero fields ... discovery failure, not a real pass");
    let violations = classify_fields(&fields);
    assert!(violations.is_empty(), "... non-allowlisted field types: {violations:?}");
}

#[test]
fn perturbation_proof_rejects_a_pathbuf_field_and_a_misnamed_string_field() {
    let synthetic = "pub struct EnforcementReceipt {\n ... }\n";  // in-memory string literal
    let fields = field_types_in_struct(synthetic, "EnforcementReceipt");
    let violations = classify_fields(&fields);
    assert!(!violations.is_empty(), "perturbation proof failed: ...");
    // then assert specific violating field names are present
}

#[test]
fn allows_a_synthetic_struct_containing_only_allowlisted_types() {
    let synthetic = "..."; // converse proof
    let fields = field_types_in_struct(synthetic, "EnforcementReceipt");
    assert_eq!(fields.len(), 7, "parser did not find all 7 synthetic fields: {fields:?}");
    let violations = classify_fields(&fields);
    assert!(violations.is_empty(), "converse proof failed: ...");
}

#[test]
#[should_panic(expected = "could not locate")]
fn panics_loudly_when_the_struct_cannot_be_located() {
    let synthetic = "pub struct SomethingElse {\n    pub x: u16,\n}\n";
    let _ = field_types_in_struct(synthetic, "EnforcementReceipt");
}
```
Map this 1:1 onto `payload_surface_scan.rs`:
1. `real_reverse_and_capture_sources_match_the_known_payload_touching_site_set()` — positive test,
   reads real `reverse.rs` + `capture.rs`, asserts the discovered set equals the known 4+3 sites
   (per RESEARCH.md's ground truth: `reverse.rs:2060,2112,2260,2272` and
   `capture.rs:178,227,331` — **note the plan must re-verify these exact line numbers against
   current source at execution time, since RESEARCH.md itself flags active-file drift risk**).
2. `perturbation_proof_flags_a_synthetic_new_body_touching_function()` — feeds an in-memory string
   containing a **differently-named** function calling `serde_json::from_slice::<Value>(body)`,
   asserts it IS flagged. **This is the literal D-15 "introduce a synthetic new payload-touching
   call site, confirm RED, revert" requirement** — "revert" is free here because the perturbation
   only ever existed as a Rust string literal, never touched a real file.
3. `converse_proof_a_known_good_only_synthetic_source_passes()` — a synthetic string containing
   only today's known call shapes, asserts zero unexpected violations (guards against a
   vacuously-strict scanner per Pitfall 3's own warning).
4. `#[should_panic]` discovery-failure guard — a synthetic string with no matching content at all
   must panic loudly, not silently return `vec![]`.

**Crate/package name for the test-run command:** `cargo test -p nono-sandbox-proxy --test
payload_surface_scan` — the real package name is `nono-sandbox-proxy`
(`crates/nono-proxy/Cargo.toml:2`), never `nono-proxy`.

**Dev-dependencies already available in `nono-proxy/Cargo.toml`** (read in full,
`crates/nono-proxy/Cargo.toml:60-72`): `tempfile`, `tokio` (`test-util`, `rt-multi-thread`,
`macros`), `rcgen`. **None of these are needed by `payload_surface_scan.rs`** — it needs only
`std::fs`/`std::env`/`std::path`, exactly like the analog. No `Cargo.toml` edit is needed for this
test. No `regex` dependency exists in this crate either (confirmed) — matches the house no-`regex`
convention.

**The honest, disclosed gap** (do not silently omit from the ADR/test doc-comment): the scan
catches every `serde_json::from_slice`/`to_vec`-on-body-bytes call by textual pattern, regardless of
enclosing function name, but it structurally cannot catch a hypothetical future body-touching
mechanism that avoids `serde_json` entirely (raw byte splice, a different serialization library).
State this plainly in the test's module doc-comment, mirroring how the analog states its own scope
("a field of a non-allowlisted type... fails this scan") without overclaiming general coverage.

---

### `proj/ADR-119-windows-technique-decision-log.md` (ADR)

**Analog:** `proj/ADR-116-tool-sandbox-disposition.md` (394 lines, read in full)

**Section skeleton, extracted verbatim in order** (copy the ordering and heading names, substituting
content per ruling):
```
# ADR-119: <Title>

**Status: Accepted**
**Phase:** 119 — ...
**Date:** 2026-09-07
**Authors:** Phase 119 execution

---

## Context
  (background: the six §4 techniques, the fork's current state per technique — reuse RESEARCH.md's
  "State of the Art" table content here almost verbatim, it is already grounded per-technique)

---

## <Per-technique sections — six of these, one per D-07 technique>
  Each needs, per D-07: verdict (ruled in / ruled out), reasoning, reversal trigger.
  Follow the ADR-116 "D-06: Considered and Rejected Intermediate Shapes" sub-heading numbering
  convention (roman-numeral or named sub-bullets) if any technique itself has sub-variants worth
  naming as considered-and-rejected (e.g. "AppContainer capability profiles" could have an
  "(i) adopt only for network-facing tools" considered-and-rejected variant) — optional, not
  required for all six.

---

## Consequences
  (numbered list, cross-references to what stays true/unaffected — see the analog's 6-item list,
  each item stating one specific downstream implication, not a summary restatement)

---

## References
  (bulleted list of every file/line cited in the rulings above, plus the canonical §4 source doc)
```

**The literal reversal-trigger wording pattern** (from ADR-116's `## D-12: Reversal Triggers +
Re-Test Point`, lines 215-247 — copy this section's *header wording and bullet structure*, not its
content):
```markdown
## D-12: Reversal Triggers + Re-Test Point

This verdict is not permanent by assumption — it is reversible on named, individually checkable
conditions. If any of the following becomes true, this ADR's Decision should be re-opened rather
than silently assumed to still hold:

- **<Named condition, bolded, imperative-present-tense clause>.** <One paragraph: what the
  condition is, why it would matter, and what specifically it would change about the verdict — not
  just "if X changes, revisit," but "if X changes, the Y criterion this Decision relies on breaks
  because Z.">
- ... (repeat, one bullet per trigger — ADR-116 has 5 for its ONE verdict; ADR-119 has SIX verdicts,
  so D-07 requires ONE reversal trigger PER technique at minimum, i.e. at least 6 bullets total,
  organized either as one combined "Reversal Triggers" section with 6+ bullets each naming its
  technique, or nested one-per-technique-section as shown in the skeleton above — planner's
  discretion per CONTEXT's "Section ordering within proj/ADR-119" discretion note)

Re-tested at <the next natural re-test checkpoint — for ADR-119 this is likely "the next UPST sync"
or "Phase 120," name whichever is concretely correct, not a vague "later">.
```
Note the closing rhetorical sentence ADR-116 uses ("A trigger list nobody is obliged to look at is
how this subsystem became a standing unexamined divergence in the first place...") — this is house
voice, not boilerplate; ADR-119 should write its own version of this sentence tailored to the
six-technique-decision-log framing, not copy it verbatim.

**Quoting the ADR-65 verdict literally (D-02's mandate):** the exact sentence to quote, verified by
RESEARCH.md against `.planning/architecture/adr-65-minifilter-go-no-go.md:123-124`:
> *"lean **No-go / Conditional-go** for a *near-term* production-driver milestone."*

Cite it exactly as ADR-116 does at its own `## D-07/D-08: Feasibility Matrix Summary` section (lines
178-197, specifically line 195): `"...§6's standing verdict is **"lean No-go / Conditional-go"** for
a production minifilter — a standing precondition this document does not revisit or presuppose
changing."` — reuse this exact citation-and-non-revisit framing for ADR-119's PPL/minifilter-adjacent
technique if the PPL section needs to reference ADR-65 (it likely will not directly, but the
AppContainer-capabilities or WFP-layers rulings may want the same "does not revisit" disclaimer if
they touch ADR-65-adjacent territory).

**Neutrality/self-check discipline (optional but house-precedented):** ADR-116 includes a
`## Neutrality Self-Check` section (lines 128-140) auditing its own Pole-A/Pole-B table for
comparative language. ADR-119 has no two-pole structure (each technique gets one verdict, not a
comparison), so this section does not transfer directly — but the underlying discipline ("state the
gap plainly... without softening") should still govern each ruling's reasoning prose.

**Placement:** `proj/ADR-119-windows-technique-decision-log.md` — **`proj/`, not
`.planning/architecture/`** (D-06, superseding the older D-46-A2 rule; ADR-116 itself lives in
`proj/`, confirming this is where new ADRs go as of this phase).

---

### `crates/nono-cli/examples/ppl_supervisor_probe.rs` (probe binary)

**Analog:** `crates/nono-cli/examples/spike_wfp_appcontainer.rs` (831 lines, read in full)

**No `[[example]]` Cargo.toml entry is needed.** Confirmed: `crates/nono-cli/Cargo.toml` has zero
`[[example]]` sections (grepped) and `spike_wfp_appcontainer.rs` itself has no companion Cargo.toml
entry — Cargo auto-discovers every `.rs` file directly under `examples/` by convention. Just drop
the new file in `crates/nono-cli/examples/ppl_supervisor_probe.rs`; `cargo run -p nono-sandbox-cli
--example ppl_supervisor_probe` will find it automatically (package name is `nono-sandbox-cli`, not
`nono-cli`, matching the same package-name-vs-directory-name distinction as `nono-sandbox-proxy`).

**Non-Windows stub + Windows-gated module structure** (lines 38-51, verbatim shape to copy):
```rust
// Non-Windows stub so the crate still compiles everywhere (examples/ is
// auto-discovered by Cargo).
#[cfg(not(target_os = "windows"))]
fn main() {
    eprintln!("spike_wfp_appcontainer is Windows-only.");
}

#[cfg(target_os = "windows")]
fn main() -> std::process::ExitCode {
    windows_spike::run()
}

#[cfg(target_os = "windows")]
mod windows_spike {
    // ... all Windows-only imports and logic live inside this module
}
```
Rename `windows_spike` → e.g. `ppl_probe` for the new file; keep the exact stub/gate shape — this is
what keeps the workspace building on non-Windows CI without any Cargo feature gymnastics.

**Doc-comment framing convention** (lines 1-36): states in prose, before any code, (1) the ONE
empirical question the spike answers, (2) what it does NOT modify ("modifies NO production code"),
(3) elevation requirements if any, (4) the exact run command. Port this shape for
`ppl_supervisor_probe.rs`'s own doc-comment, substituting the WFP/AppContainer question for: "Can a
Low-IL contained child open its Medium-IL supervisor process for PROCESS_VM_WRITE /
PROCESS_TERMINATE, or open one of its threads for SetThreadContext? Record what actually comes
back." **Unlike the WFP spike, this probe does NOT require elevation** (per RESEARCH.md's D-08
analysis — `OpenProcess`/`OpenThread` attempts do not need `SeDebugPrivilege` or Administrator; a
denial itself, `ERROR_ACCESS_DENIED`, is the expected/interesting measurement, not a setup failure).
State this in the doc-comment explicitly since it's the opposite constraint from the WFP analog.

**GetLastError-recording discipline** (pattern throughout the analog, e.g. lines 293-299,
620-625): every failed Win32 call is wrapped in a `Result<T, String>`-returning helper via
`fmt_err(unsafe { GetLastError() }, "<call name> failed")`, never silently swallowed. Port this
`fmt_err` helper verbatim:
```rust
fn fmt_err(status: u32, ctx: &str) -> String {
    format!("{ctx} (win32 status {status}, 0x{status:08x})")
}
```
D-08's own instruction — "record what actually came back," not just success/failure — makes this
discipline load-bearing for the probe, not optional.

**RAII handle-guard pattern** (lines 188-230, `WfpEngine`/`WfpSecurityDescriptor`/`OwnedFileHandle`,
each a tuple-struct wrapping a raw handle with a `Drop` impl closing it exactly once): port the same
shape for any `HANDLE` the probe opens (e.g. an `OwnedProcessHandle(HANDLE)` wrapping the result of
`OpenProcess`), rather than manually calling `CloseHandle` at every early-return site.

**`// SAFETY:` comment discipline** (present on every single `unsafe` block in the analog, e.g. lines
125-126, 195-196, 213-214): this repo's CLAUDE.md requires `// SAFETY:` docs on all unsafe FFI; the
analog is dense with a correct example of this on every call site. Follow the same one-line-above-
the-block convention.

**Windows-sys imports already available, no `Cargo.toml` change needed:**
`crates/nono-cli/Cargo.toml:169` already enables `Win32_System_Threading` (needed for
`OpenProcess`/`PROCESS_VM_WRITE`/`PROCESS_TERMINATE`/`OpenThread`/`THREAD_SET_CONTEXT`) and
`Win32_Security` (needed for token/handle types). **Not currently enabled:** no
`Win32_System_Diagnostics_ToolHelp` feature is present — if the probe's PID-discovery mechanism
uses `CreateToolhelp32Snapshot`/`Process32First`/`Thread32First` (RESEARCH.md's "option 1"), this
feature must be added to `crates/nono-cli/Cargo.toml`'s `windows-sys` feature list. RESEARCH.md's
recommended-simpler "option 2" (a test-only `NONO_TEST_SUPERVISOR_PID` env var the harness itself
sets, sidestepping process-tree walking entirely) avoids this dependency addition altogether — if
the planner follows that recommendation, **no Cargo.toml edit is needed at all** for this probe,
matching the phase's "no new dependencies" framing.

**Cross-security-context `OpenProcess` test pattern** (secondary analog, for the probe's actual
open-and-check logic): `crates/nono-cli/tests/daemon_handle_baseline.rs:1079-1129` (excerpted here,
read in full):
```rust
let child_process_handle = unsafe {
    // SAFETY: dwProcessId is a valid PID from CreateProcessW.
    OpenProcess(PROCESS_QUERY_INFORMATION, 0, tenant_b_pi.dwProcessId)
};
assert!(
    !child_process_handle.is_null(),
    "OpenProcess(QUERY_INFORMATION) on AppContainer B child failed: {}",
    std::io::Error::last_os_error()
);
```
Note the `std::io::Error::last_os_error()` idiom here as an alternative/companion to the WFP
analog's `fmt_err(GetLastError(), ...)` — both surface the OS error; either is acceptable, but pick
one and use it consistently in the new probe. Also see `spawn_appcontainer_child_for_test` (defined
at `daemon_handle_baseline.rs:1372`) as the closest existing "spawn a real contained child for a
test/probe" helper, though it is AppContainer-shaped (Job Object + AppContainer token), not
`BrokerLaunchNoPty`-shaped — RESEARCH.md's arm-selection analysis (§D-08) says the probe should run
under `BrokerLaunchNoPty`, which has no existing test-side spawn helper; the probe will need to
either invoke the real `nono` CLI as a subprocess (simplest — spawn `nono run` with whatever profile
flips `prefers_low_il_broker`, with the probe binary itself as the payload command) or replicate a
reduced version of the broker-spawn path. **This is a probe-design decision RESEARCH.md flags as an
open question (which flag sets `prefers_low_il_broker`) — resolve it via `grep -rn
"prefers_low_il_broker" crates/nono-cli/src/` before writing the probe**, not assumed here.

**Output/reporting convention** (lines 682-829, `run()`/`print_line()`/`interpret()`): the analog
prints a clearly labeled `=== nono <NAME> SPIKE (Phase NN) ===` header, then one line per sub-test
with a fixed-width verdict string (`BLOCKED`/`NOT BLOCKED`/`INDETERMINATE`), then an `interpret()`
function that prints a plain-English paragraph reacting to the specific verdict combination
observed. Port this shape: `=== nono PPL/Supervisor-Posture PROBE (Phase 119) ===`, one line per
access mask attempted (`PROCESS_VM_WRITE`, `PROCESS_TERMINATE`, `SetThreadContext` via `OpenThread`)
with its `GetLastError()` value, then a plain-English interpretation paragraph — this output is what
gets pasted into ADR-119's PPL section per D-08's "record what actually came back."

---

### D-04 banner-pointer test (no existing precedent — state plainly)

**Direct answer to "how is `output.rs` banner text currently tested":** it is **not tested at all**.
`print_banner` (`crates/nono-cli/src/output.rs:34-48`) calls `eprintln!` directly and returns `()`;
it has zero test coverage today. The file's `#[cfg(test)] mod tests` block (starts at line 1820, 24
`#[test]` functions read across lines 1831-2374) tests only **string-returning** helpers
(`dry_run_command_line`, `render_diagnostic_footer`, `normalize_terminal_line_endings`) or
**does-not-panic smoke tests** (`print_capabilities_with_unix_socket_does_not_panic`,
`print_blocked_grants_collapsed_and_verbose_do_not_panic`) — never a captured-stderr content
assertion. **This changes the planner's task shape**: there is no in-module pattern to extend;
the new test must be a **subprocess-capture integration test** in `crates/nono-cli/tests/`, a
different mechanism from anything in `output.rs` itself.

**Analog for the subprocess-capture mechanism:** `crates/nono-cli/tests/env_vars.rs` (excerpted,
lines 1-31, read in full for this section):
```rust
#[path = "common/mod.rs"]
mod common;

use std::process::Command;

fn nono_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_nono"))
}

/// Combine stdout + stderr for assertion checking (nono writes UX to stderr).
fn combined_output(output: &std::process::Output) -> String {
    let mut s = String::from_utf8_lossy(&output.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&output.stderr));
    s
}
```
This is directly reusable: `print_banner` writes to stderr via `eprintln!`, so the new test needs
exactly this `nono_bin()` + `combined_output()` shape — spawn `nono_bin()` with some cheap
subcommand that reaches `print_banner` before doing anything else (`app_runtime.rs:248`/`:257` show
it is called from `run_command_with_banner_and_update` and `run_or_detach`, i.e. essentially every
command path unless `--silent`), capture combined output, and `assert!(output.contains("<the new
pointer text>"))`. **Do not add `--silent`** to the test's invocation (that would suppress the very
banner being asserted) — pick a fast, side-effect-free subcommand instead (e.g. `nono --version` or
`nono --help`, whichever still reaches `print_banner`; confirm which does before writing the test,
since some subcommands may short-circuit before the banner call).

**Where the new banner line goes:** `crates/nono-cli/src/output.rs:34-48` (`print_banner`), adding
one more `eprintln!(...)` line after the existing version line (lines 42-47). Per D-04's own
"content-free" constraint (RESEARCH.md's Established Patterns: "the one product pointer must not
become a content channel") the new line must be a static string (the docs URL/pointer text), not
interpolate any session data.

---

### `docs/cli/internals/security-boundary.mdx` (new docs page)

**Analog:** `docs/cli/internals/security-model.mdx` (419 lines; frontmatter + first 20 lines and
lines 340-418 read this session)

**Frontmatter convention** (lines 1-4, verbatim):
```
---
title: Security Model
description: Trust boundaries, Landlock + seccomp-notify layering, and the rationale behind nono's supervisor architecture
---
```
No H1 heading follows in this page — body text starts immediately after frontmatter (contrast with
`windows-security-model.mdx`, which DOES add a redundant `# Windows Security Model` H1 right after
its frontmatter, lines 1-6). **Match `security-model.mdx`'s no-redundant-H1 convention** for the new
page, since D-01 places it in the same `internals/` group and the nav sidebar already supplies the
title from frontmatter.

**Table style** (lines 16-20, 350-357, 390-397 — three distinct tables in the analog, all the same
convention): standard GFM pipe tables, header row + separator row, left-aligned, short cell content
(no embedded line breaks). The new page's D-05 "compact summary table linking to
`proj/ADR-119...`" should follow this exact style: one row per technique, columns something like
`| Technique | Verdict | Why (short) | Full reasoning |` with the last column linking out.

**Cross-link form (CI-enforced):** `windows-security-model.mdx:213` — `[Windows Installer
Strategy](/cli/development/windows-installer-strategy)` — **absolute path starting with `/cli/`**,
never a relative `../` link. RESEARCH.md confirms (`.github/workflows/ci.yml` `docs-checks` job)
that the CI docs check "rejects non-canonical absolute links in `docs/cli/**` that don't start with
`/cli/` or `/assets/`" — so every cross-link this phase adds (both directions between
`security-model.mdx`/`windows-security-model.mdx`/the new `security-boundary.mdx`) must use this
`/cli/internals/security-boundary`-style absolute form, and the new page's file plus its
`docs/docs.json` nav entry **must land in the same commit** or CI fails on a nav-entry-without-file
gap.

**Section-content sourcing:** for BOUND-01/02, do not draft new prose from scratch where RESEARCH.md
already supplies verified per-path facts — its "D-09" and "D-15" sections above give the exact
CONNECT-vs-reverse-proxy split and the `MinifilterAbsence` code excerpt to paraphrase/quote. See the
"Shared Patterns" section below for the exact `MinifilterAbsence` block to cite.

---

### `docs/cli/internals/security-model.mdx` (modify — cross-link + one-sentence disclaimer, D-03)

**Analog:** itself. Insert the cross-link near the top (e.g. right after the intro paragraph, line
8, before `## Trust Boundaries`) using the same `[Text](/cli/internals/security-boundary)` absolute
form as `windows-security-model.mdx:213`. The one-sentence Unix-scope disclaimer belongs in the same
vicinity — e.g. "This page describes the Unix backends (Landlock, Seatbelt); see [Windows Security
Model](/cli/development/windows-security-model) for the Windows implementation." Exact wording is
Claude's Discretion per CONTEXT.

### `docs/cli/development/windows-security-model.mdx` (modify — cross-link, D-03)

**Analog:** itself, and its own existing cross-link at line 213 as the template for the new one.
**⚠ Directory is gitignored-but-tracked** (`.gitignore:19` matches `docs/cli/development/`,
confirmed via `git ls-files` in RESEARCH.md) — staging this edit requires `git add -f
docs/cli/development/windows-security-model.mdx`; a plain `git add .` will silently exclude it and
`git status`/`git diff --cached` should be checked before committing.

### `docs/docs.json` (modify — nav entry, D-01/D-05)

**Analog:** the existing `"Platform Internals"` group's `pages` array (lines 66-76, read this
session):
```json
{
  "group": "Platform Internals",
  "pages": [
    "cli/internals/index",
    "cli/features/execution-modes",
    "cli/internals/security-model",
    "cli/internals/landlock",
    "cli/internals/seatbelt",
    "cli/internals/wsl2",
    "cli/internals/wsl2-feature-matrix",
    "cli/internals/application",
    "cli/internals/signing",
    "cli/internals/containers"
  ]
}
```
Insert `"cli/internals/security-boundary"` immediately after `"cli/internals/security-model"` (line
71) in this array. Slug/nav placement is Claude's Discretion per CONTEXT, but this is the obvious
adjacent-insertion point given D-01's "linked from both existing security-model docs" framing.

## Shared Patterns

### The "quote literal verdict text, never paraphrase" convention (D-02)
**Source:** `proj/ADR-116-tool-sandbox-disposition.md:194-197` (citing ADR-65) and
`.planning/architecture/adr-65-minifilter-go-no-go.md:123-124` (the source text)
**Apply to:** `docs/cli/internals/security-boundary.mdx` (BOUND-02 section) and
`proj/ADR-119-windows-technique-decision-log.md` (any ruling touching the minifilter/per-file-read
question)
```text
Recommendation (verbatim, adr-65-minifilter-go-no-go.md:123-124): "lean No-go / Conditional-go
for a near-term production-driver milestone."
```

### The `MinifilterAbsence` registry-row code anchor (D-14, BOUND-02 — reuse, do not duplicate)
**Source:** `crates/nono-cli/src/exec_strategy_windows/layer_registry.rs:1009-1021`
**Apply to:** `docs/cli/internals/security-boundary.mdx` (quote or closely paraphrase, citing the
file:line), and `proj/ADR-119...` if a ruling references it
```rust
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
Its companion assertion lives at `crates/nono-cli/src/agent_daemon/launch.rs:3833-3854`
(`minifilter_absence_classifies_not_applicable_never_unconfirmed`) — already green, no new test
needed per D-14.

### Discovery-over-allow-list, plan-by-class (D-15, the standing house rule)
**Source:** `crates/nono-cli/tests/receipt_content_free_scan.rs` (whole file; see Pattern
Assignments above) and RESEARCH.md's Pitfall 3
**Apply to:** `crates/nono-proxy/tests/payload_surface_scan.rs` exclusively this phase, but this is
the general house convention any future discovery test in this repo should also follow: assert
against the discovered set (`assert_eq!` against a known-good list treated as *data to compare
against*, never as *the target the scanner is told to look for*), and always pair a positive test
with an in-memory-string perturbation test.

### Subprocess-capture test scaffolding for stderr-only CLI output
**Source:** `crates/nono-cli/tests/env_vars.rs:1-31`
**Apply to:** the new D-04 banner-assertion test
```rust
fn nono_bin() -> Command { Command::new(env!("CARGO_BIN_EXE_nono")) }
fn combined_output(output: &std::process::Output) -> String {
    let mut s = String::from_utf8_lossy(&output.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&output.stderr));
    s
}
```

### Unwrap/expect policy in test files (all analogs)
`receipt_content_free_scan.rs` uses `.unwrap_or_else(|e| panic!(...))` throughout — **never bare
`.unwrap()`/`.expect()`** despite being test code; this is consistent with the general house style
even though `#[allow(clippy::unwrap_used)]` is permitted in test modules per CLAUDE.md.
`spike_wfp_appcontainer.rs` and `daemon_handle_baseline.rs` similarly avoid bare `.unwrap()`,
preferring `.unwrap_or_else(|e| panic!(...))` or explicit `if/else` + `Err(format!(...))`. **No
analog file in this phase's pattern set declares `#![allow(clippy::unwrap_used)]` or a per-function
`#[allow(clippy::unwrap_used)]`** — all three achieve unwrap-free test code without needing the
allowance. New test/probe files in this phase should follow the same discipline rather than reach
for the allowance as a shortcut.

## No Analog Found

| File | Role | Data Flow | Reason |
|---|---|---|---|
| D-04 banner-content test (in-module) | test | request-response | No file in `output.rs`'s existing `#[cfg(test)]` module tests printed/stderr content directly (all existing tests target string-returning helpers or assert no-panic) — the closest usable mechanism is a **different-crate** subprocess-capture test (`env_vars.rs`), not an in-module extension. Flagged explicitly per the phase brief's "what matters most" #4. |
| `crates/nono-cli/examples/ppl_supervisor_probe.rs`'s cross-tenant/cross-arm spawn helper | utility | event-driven | No existing helper spawns a `BrokerLaunchNoPty` child specifically for testing; `daemon_handle_baseline.rs`'s `spawn_appcontainer_child_for_test` is the closest shape but targets AppContainer, not the broker-arm path D-08 needs measured. The probe will likely need to shell out to the real `nono` CLI rather than replicate broker-spawn logic in-process — this is a probe-design decision, not a missing pattern, but no ready-made in-process helper exists. |

## Metadata

**Analog search scope:** `crates/nono-cli/tests/`, `crates/nono-cli/examples/`,
`crates/nono-cli/src/output.rs`, `crates/nono-cli/src/app_runtime.rs`, `crates/nono-proxy/Cargo.toml`
+ `src/reverse.rs`/`src/capture.rs` (facts only, per RESEARCH.md — not re-read this session, all
line numbers taken from RESEARCH.md's already-verified citations), `proj/ADR-116*.md`,
`proj/ADR-111*.md` and `proj/ADR-113*.md` (section-header skim only), `docs/cli/internals/*.mdx`,
`docs/cli/development/windows-security-model.mdx`, `docs/docs.json`.
**Files scanned:** 9 read in full or targeted excerpt this session, plus RESEARCH.md's own
already-verified citations reused without re-reading (per the "no re-reads" rule — RESEARCH.md's
`reverse.rs`/`capture.rs`/`layer_registry.rs`/`launch.rs` citations are treated as ground truth here,
not re-grepped).
**Pattern extraction date:** 2026-09-07
