---
phase: 126-path-semantics-adaptations
plan: 06
subsystem: path-semantics
tags: [windows, argv, utf-16, createprocessw, osstring, wpath-02, "1521"]
requires: [126-05]
provides:
  - "Lossless UTF-16 command line for the direct, supervised and broker Windows launch (wide quote port, OsString builders)"
  - "RunArgs.command / WrapArgs.command are Vec<OsString>"
  - "command_display::display_arg_escaped / display_argv_escaped: the single argv-to-text view for audit/receipt/diagnostics"
  - "command_display::argv_to_strings_strict: Unix fail-closed conversion"
affects: [126-08 (agent launch clap field untouched), 126-07 (env handling untouched)]
key-files:
  modified:
    - crates/nono-cli/src/exec_strategy_windows/launch.rs
    - crates/nono-cli/src/exec_strategy_windows/mod.rs
    - crates/nono-cli/src/exec_strategy_windows/network.rs
    - crates/nono-cli/src/exec_strategy.rs
    - crates/nono-cli/src/execution_runtime.rs
    - crates/nono-cli/src/command_runtime.rs
    - crates/nono-cli/src/command_display.rs
    - crates/nono-cli/src/cli.rs
decisions:
  - "Two argv views in execute_sandboxed: command_os (Vec<OsString>, the launch argv) and command (Vec<String>, text for audit/rollback/supervised). Windows text = escaped form (total); Unix text = strict conversion that errors"
  - "Old quote_windows_arg(&str) kept as a #[cfg(test)] oracle only"
  - "validate_windows_command_args (core lib, string-based path heuristic) fed a lossy VIEW of argv; the view is never passed to the child"
metrics:
  tasks: 2
  completed: 2026-10-21
---

# Phase 126 Plan 06: Lossless argv to CreateProcessW Summary

A non-Unicode argument (e.g. an unpaired UTF-16 surrogate) now travels from clap to `CreateProcessW` and to the broker command line unchanged on the direct and supervised Windows paths (#1521 adapted, D-14).

## Commits
- 10951357 feat: wide-character command line builders (Task 1)
- 8497e685 feat: OsString argv from clap, escaped display, Unix strict conversion (Task 2)

## What changed
- `launch.rs`: `push_quoted_wide` / `quote_windows_arg_wide(&OsStr) -> Vec<u16>` operate on raw u16 units (only ASCII space/tab/quote/backslash are inspected, algorithm unchanged). `build_command_line` takes `&[OsString]`; `build_broker_command_line` has no `to_string_lossy`. `normalize_windows_launch_path` strips `\\?\` / `\\?\UNC\` on u16 units. New `path_to_u16_null_terminated` (encode_wide) is used for application name, cwd and the two broker application names. `prepare_runtime_hardened_args` is `OsString` in/out (comparisons via `OsStr::eq_ignore_ascii_case`).
- `exec_strategy_windows::ExecConfig.command` is `&[OsString]`.
- `cli.rs`: run and wrap `command` are `Vec<OsString>` (`value_parser!(OsString)`). Learn and `agent launch` fields untouched.
- `command_runtime.rs`: `OsString::from(String)` round trips removed.
- `execution_runtime.rs`: `command_os` is the launch argv; `command: Vec<String>` comes from `argv_text_view` (Windows: `display_argv_escaped`; Unix: `argv_to_strings_strict`, error naming the argument position). `resolve_program` (both platforms) takes `&OsStr`.

## Remaining `to_string_lossy` (listed per acceptance criteria)
- `launch.rs`: none in `build_command_line`, `build_broker_command_line`, application name or cwd construction. Remaining hits are env-block/path-keyed strings (plan 07 owns env), `is_under_dev_target_root` (string API, path-prefix check, not argv) and test code.
- `execution_runtime.rs:422`: cap-pipe path text, not argv.
- `exec_strategy_windows/mod.rs`: one deliberate site, the validation view for `Sandbox::validate_windows_command_args` (see Deviations).

## TDD / RED and perturbation evidence (D-00)
- Task 1: tests written against lossy stubs with the new signatures. RED by assertion: 6 of 7 `command_line_*` tests failed (the differential test passed against the stub, as expected). After implementation 13 passed in `broker_dispatch_tests`.
  - Perturbation 1: `build_broker_command_line` arg fed through `to_string_lossy` -> `command_line_broker_preserves_unpaired_surrogate` RED; restored.
  - Perturbation 2: backslash branch `backslashes * 2 + 1` -> `* 2` in the wide port -> differential test RED; restored.
- Task 2:
  - Perturbation 3: `argv_text_view` (Windows) switched to `to_string_lossy` -> `argv_text_view_escapes_unpaired_surrogate_and_never_fails` RED; restored.
  - Perturbation 4: escape branch replaced by U+FFFD -> `escaped_display_renders_unpaired_surrogate_without_loss` and the flow test RED; restored.
  - Perturbation 5 (cross, linux-gnu): `argv_to_strings_strict` made lossy -> `strict_conversion_refuses_non_utf8_with_position` and `argv_text_view_refuses_non_utf8_on_unix` RED; restored.
  - Honest gap: the clap parse test (`run_and_wrap_command_accept_unpaired_surrogate_unchanged`) was not run against the pre-change `Vec<String>` field. The pre-change RED is by construction (the `OsString` literal in `args.command` comparison does not type-check against `Vec<String>`, and clap's `String` parser rejects non-Unicode); no separate failing run was recorded.
  - Perturbation backups were file copies; no `git checkout`/`restore` used.

## Gates
- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean.
- `cross clippy --workspace --target x86_64-unknown-linux-gnu ...` exit 0; `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin ...` (SDKROOT unset) exit 0.
- `cross test --target x86_64-unknown-linux-gnu` of strict_conversion, argv_text_view, escaped_display: 4 passed.
- Windows `--bin nono`: 2192 passed, 9 failed, 2 ignored. The 9 are the known baseline (audit_session x1, config::tests x6, labels_guard x1, profile_cmd short_name x1).
- Not performed: live `nono run` with a surrogate argument from PowerShell (unit tests prove the raw u16 command line; no live child launch was exercised).

## Deviations from Plan
1. [Rule 3] `Sandbox::validate_windows_command_args` (core library, `&[String]`, a large string-based path-argument heuristic) was not converted to `OsStr`: that is out of this plan's scope and would touch the policy-free library API. The call site builds a lossy text VIEW used only for the pre-launch validation; it is never passed to the child. A lone surrogate becomes U+FFFD in that view, which cannot turn a denied absolute-path prefix into an allowed one. Kernel enforcement is unchanged.
   - Correction (126 review WR-05, fixed): the premise above was false. A granted directory may itself be named U+FFFD (a legal NTFS name), so a lossy view could make an argument outside the grant look inside it. The view is now built by `argument_validation_view`, which renders a lone surrogate as `*` (never a real name component), so a surrogate can only make an argument look less allowed.
2. [Rule 3] `network.rs` and `launch.rs` test fixtures (`ExecConfig { command }`, `Vec<String>` literals) adapted to `OsString` (compiler-flagged cascade, in scope per must_haves).
3. [Rule 3] `exec_strategy.rs` / `exec_strategy_windows/mod.rs`: `resolve_program` signature changed to `&OsStr` (not in the plan's file list; required so the program name needs no `&str`). Error text uses the escaped display.
4. `format_os_command_line` was drafted and removed: no consumer, dead code is forbidden. `format_command_line` call sites all hold `String`s (audit/session metadata), so no `format_command_line` change was needed.
5. The plan's Task 1 `<files>` omitted `network.rs` and `execution_runtime.rs`; both needed minimal edits to keep Task 1 compiling and were committed with it.

## Known Stubs
None.

## Threat Flags
None beyond the plan register. T-126-06-01..04 mitigated (raw-u16 tests for direct and broker, differential quoting, single escaped display, Unix strict conversion proven under cross). The residual is deviation 1 (validator sees a lossy view).

## Self-Check: PASSED
Files exist: this SUMMARY and every modified source file. Commits 10951357 and 8497e685 present. STATE.md / ROADMAP.md untouched; untracked `.planning/NONO_AGENT_RUNTIME_CHARTER_v0.1.md` and `specs/` not staged.
