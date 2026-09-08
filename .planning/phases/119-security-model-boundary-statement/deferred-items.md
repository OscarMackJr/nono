# Deferred Items — Phase 119

Out-of-scope discoveries logged per the executor scope-boundary rule (not fixed,
not blocking).

## From Plan 119-03 (shell defect diagnosis + fix)

- **Pre-existing test-isolation bug: `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`
  writes to the real `%APPDATA%\nono\profiles\my-agent.json` (not a tempdir), and a parallel
  `cargo test -p nono-sandbox-cli --bin nono` run races another test for that same path.** When it
  loses the race it panics with `Profile file already exists`, and because that panic occurs while a
  shared `env lock` `Mutex` is held, every subsequent `config::tests::*` test in the same process
  cascades to `env lock: PoisonError`. Verified pre-existing and unrelated to this plan's change:
  - `cargo test -p nono-sandbox-cli --bin nono profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`
    (isolated) — PASS.
  - `cargo test -p nono-sandbox-cli --bin nono config::tests:: -- --test-threads=1` (after removing the
    stray `my-agent.json`) — 13/13 PASS.
  - Full `--bin nono` suite: 1738 passed / 9 failed, all 9 traceable to this one root cause plus the
    already-documented D-31 non-elevated-host `labels_guard` limitation (see
    `117-30-SUMMARY.md`) and one `audit_session` test riding the same poisoned-lock cascade.
  - Not touched by this plan: no file in `profile_cmd.rs` / `config/mod.rs` / `audit_session.rs` was
    modified here; the only production file changed was
    `crates/nono-cli/src/exec_strategy_windows/supervisor.rs`.
  - Suggested fix (not actioned): scope `test_init_allowed_when_pack_has_same_short_name`'s profile
    write to a tempdir (`NONO_HOME`/`APPDATA` override) instead of the real user profile directory,
    matching the isolation pattern already used elsewhere in the suite.
