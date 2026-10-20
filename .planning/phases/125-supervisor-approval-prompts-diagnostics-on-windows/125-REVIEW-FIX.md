---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
fixed_at: 2026-10-20T00:00:00Z
review_path: .planning/phases/125-supervisor-approval-prompts-diagnostics-on-windows/125-REVIEW.md
iteration: 1
findings_in_scope: 8
fixed: 8
skipped: 0
status: all_fixed
---

# Phase 125: Code Review Fix Report

**Source review:** 125-REVIEW.md
**Scope (operator decision):** CR-01, CR-02, WR-01..WR-06. CR-03 deliberately NOT fixed (stays an open live probe, row 9 added to 125-HUMAN-UAT.md). Info findings out of scope.

All logic fixes below are classed "fixed: requires human verification" for the live-console parts (WR-01, WR-02, WR-06); the pure decision logic is unit-tested, the Win32 glue is not exercised on this host (no interactive console).

## Fixed Issues

### CR-01: `nono why` reported DENIED for unenforced deny rules
**Commit:** 81e78fb1 (follow-up 18d3d07d, unused import)
**Files:** `crates/nono-cli/src/why_runtime.rs`
**RED:** `unenforced_deny_reports_allowed_with_note`, `unenforced_deny_equal_to_allowed_dir_reports_allowed` (both asserted ALLOWED, got Denied).
**Fix:** new `path_verdict(.., deny_enforced)`; the `filesystem.deny` short-circuit applies only where `FILESYSTEM_DENY_ENFORCED` (`cfg!(target_os = "macos")`). Elsewhere `query_path` answers and an ALLOWED result gets a "NOTE: a filesystem.deny rule (...) names this path but is not enforced on this platform" suffix on `reason`. The Linux deny == allowed-dir case takes the same path (Landlock cannot deny inside an allow). A deny with no covering grant still reports the allow-list DENIED (truthful). `enforced_deny_still_short_circuits` pins the macOS behaviour. A new `note` field on `QueryResult::Allowed` was avoided (about 15 constructors); the note rides on `reason`.

### CR-02: sensitive-root guard bypassed by `..` / symlinks
**Commit:** bf108653
**Files:** `crates/nono-cli/src/query_ext.rs`
**RED:** `guard_resolves_parent_dir_before_classifying` (got `--write <appdata>/gh/..`). `guard_refuses_unresolvable_parent_dir` already passed (kept as regression); `guard_resolves_symlinked_parent` is unix-only.
**Fix:** `is_over_broad_parent` and `suggested_flag_parts_with` classify `canonical_for_classification(path)` (nearest-existing-ancestor canonicalization, so `a/link/..` follows the real filesystem instead of collapsing lexically). Any `..` that survives is refused (exact-file flag); a resolved `..` is replaced by its resolved form in the suggestion. UNC paths are never canonicalized (no outbound SMB to an agent-chosen host), and the raw spelling is root-checked structurally first (a drive-relative `C:` would canonicalize to the cwd). Component comparison only.

### WR-01: pump stalls on a CR beyond the 512-record window; no drain
**Commit:** 0ee8fd18 (shared with WR-02, same function)
**Files:** `crates/nono-cli/src/exec_strategy_windows/supervisor.rs`
**RED:** `plan_queue_forwards_a_line_past_the_old_window`, `plan_queue_drains_leading_non_input_records`, `plan_queue_forwards_a_keystroke_outside_line_mode`, `plan_queue_drains_an_oversized_window`.
**Fix:** pure `plan_queue(events, line_mode, window_full)`; the pump sizes its peek from `GetNumberOfConsoleInputEvents` (cap 65536), forwards on CR (or any character outside line mode), consumes leading non-input records with `ReadConsoleInputW`, and drains an oversized window rather than wedging (input is lost, never forwarded or granted). Echo-while-typing (b) cannot be fixed without taking over line editing; documented in the pump doc and HUMAN-UAT row 10.
**Status:** fixed: requires human verification (Win32 glue unexercised here; HUMAN-UAT 5, 10).

### WR-02: blocked pump silently denies every approval
**Commits:** 0ee8fd18 (writer thread), 205dc72f (denial reason)
**Files:** `supervisor.rs`, `crates/nono-cli/src/terminal_approval.rs`
**RED:** `child_input_writer_never_blocks_the_pump` (try_send blocked on a stuck sink; synchronised on an entered-write event, 3 s receive timeout), `guard_failure_reason_names_the_cause`.
**Fix:** `ChildInputWriter` owns a duplicate of the child stdin handle on its own thread behind a capacity-1 channel; the pump only `try_send`s and keeps unsent bytes pending, so it always returns to the park check. `TerminalApproval` now puts the guard error (for example "console input pump did not park") in the denial reason instead of the generic "No console available". D-14a/D-37/D-38 preserved: the pump still forwards only pre-prompt type-ahead, parks during a prompt, nothing grants on error.
**Not addressed:** `stdin.read` blocking if a racing reader steals the peeked line. The pump only exists on the non-shared-console arms; the 500 ms park timeout keeps that fail-closed and the reason is now visible. Residual.

### WR-03: existing-target branch and `--allow-cwd` skip the class rule
**Commit:** 5f50e95c
**Files:** `query_ext.rs`, `profile_save_runtime.rs`, `diagnostic/formatter.rs`
**RED:** `existing_sensitive_directory_suggestion_is_over_broad` (host), `test_footer_never_suggests_allow_cwd_for_sensitive_cwd` (cross, linux; failed on the assertion before the fix). `existing_sensitive_directory_is_refused` (profile-save) passed on first run because its wiring was written first; its RED rests on the pure query_ext test.
**Fix:** `suggestion_is_over_broad(_with)`; the formatter's `is_path_suggestion_protected` refuses an existing sensitive-root directory, profile-save returns the new `RefusedOverBroad` outcome (with a user note), and `--allow-cwd` is gated on `!is_over_broad_grant_target(current_dir)`. Helpers are cfg-gated to Unix (formatter and profile-save are Unix-only modules) in 18d3d07d.

### WR-04: `why --self` merged hypothetical domain flags
**Commit:** 03b366b3
**Files:** `cli.rs`, `why_runtime.rs`
**RED:** `test_why_self_rejects_domain_context_flags` (verified red by temporarily removing the attribute), `deny_only_domain_context_is_rejected`.
**Fix:** `--allow-domain`/`--deny-domain` `conflicts_with = "self_query"`; `--self` uses the persisted lists only. Non-`--self` branches reject a deny-only domain list (`check_domain_context`, ADR-108 reason). The check uses the expanded allow list, which includes network-profile hosts, so it can only be more permissive than `nono run`, never reject a valid config.

### WR-05: replay cache saturation
**Commit:** d72db078
**Files:** `request_ids.rs`, `exec_strategy_windows/supervisor.rs`
**RED:** `bad_token_requests_do_not_consume_replay_slots`, `cap_denies_new_without_insert` (new message contract).
**Decision: NO eviction.** Request ids are chosen by the sandboxed peer, so they are not unpredictable; an evicted id could be re-presented with a captured valid request, reopening the replay window the cache closes. No safe design exists, so the cache stays fail-closed at 4096 accepted requests. The denial now states the ceiling and the recovery (restart the session) and the reasoning is documented on `CACHE_FULL_REASON`. This ceiling should be recorded as accepted in 125-APPR-DISPOSITIONS.md (not edited here).
**Bad-token slots:** the Windows dispatcher now records the id only after the constant-time token check. No replay window is opened: a request failing the token check is denied and never accepted, and every accepted id is recorded before any backend runs. This supersedes the D-29 ordering comment. Unix has no session token; unchanged.

### WR-06: Windows consent prompts wrote to stderr
**Commit:** eef7f9cd
**Files:** `crates/nono-cli/src/terminal_prompt.rs`
**RED:** `write_str_goes_to_the_console_output_handle`.
**Fix:** `WindowsConsole` opens `\\.\CONOUT$` beside `CONIN$` and writes there; `console()` fails (so the request is denied, D-02) and `available()` is false when CONOUT$ cannot be opened.
**Status:** fixed: requires human verification (HUMAN-UAT 10).

## Skipped Issues

None in scope. CR-03 was excluded by operator decision and is tracked as HUMAN-UAT row 9 ("OPEN, not fixed"); it remains an open residual.

## Test and gate record

- Windows `cargo test -p nono-sandbox-cli --bin nono`: 2094 passed, 9 failed (exactly the baseline 9: audit_session x1, config x6, labels_guard x1, profile_cmd test_init_allowed_when_pack_has_same_short_name), 2 ignored.
- `nono-sandbox --lib` not run: core crate untouched.
- `cargo fmt --all -- --check`: clean. Host `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: clean.
- `cross clippy --workspace --all-targets --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: only the 3 accepted `boundary_pointer_banner.rs` dead-code errors (POINTER_TEXT, combined_output, nono_bin).
- `cargo-zigbuild clippy --workspace --all-targets --target x86_64-apple-darwin` (SDKROOT unset): same 3 accepted errors only.
- `cross test -p nono-sandbox-cli --bin nono --target x86_64-unknown-linux-gnu`: 2103 passed, 1 failed. The failure is `rollback_commands::tests::shorten_home_replaces_prefix` (container HOME shape, file untouched by this fix set; not caused by it). Includes the formatter, profile-save and symlink guard tests.
- No orphaned cross containers after the runs (`docker ps` shows only the pre-existing buildkit container).

---

_Fixed: 2026-10-20_
_Fixer: Claude (gsd-code-fixer)_
_Iteration: 1_
