---
phase: 126
slug: path-semantics-adaptations
status: complete
nyquist_compliant: true
wave_0_complete: true
created: 2026-10-20
---

# Phase 126 — Validation Strategy

> Per-phase validation contract for feedback sampling during execution. Source: 126-RESEARCH.md §Validation Architecture.

---

## Test Infrastructure

| Property | Value |
|----------|-------|
| **Framework** | Rust built-in test harness (cargo test), `tempfile`, `proptest` |
| **Config file** | none (workspace `Cargo.toml`); lints `-D warnings -D clippy::unwrap_used` |
| **Quick run command** | `cargo test -p nono-sandbox-cli --bin nono policy::tests::` (verified to match 86 tests) |
| **Full suite command** | `cargo test --workspace --all-targets` (Windows `--bin nono` baseline = 9 known failures) + `cargo fmt --all --check` + `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` |
| **Cross gates** | `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`; `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (`SDKROOT` unset) |
| **Estimated runtime** | quick ~60s; full ~25+ min (36-binary CLI sweep stalls; run in background) |

Selector rule: every selector must run >= 1 test (confirm with `-- --list`). Packages: `nono-sandbox`, `nono-sandbox-proxy`, `nono-sandbox-cli --bin nono` (no lib target). `make` is absent on this host.

---

## Sampling Rate

- **After every task commit:** the task's new test filter + quick run command
- **After every plan wave:** full suite command
- **Phase gate:** full suite + both cross clippy gates + `cross test -p nono-sandbox-cli --bin nono policy::tests::` (Linux #2019 answer) green before `/gsd-verify-work`
- **Max feedback latency:** ~120 seconds for the quick loop

Every new test: RED on the pre-change fork first, then a perturbation proof (revert the one guarding line, expect RED). Perturbation runs are sequential; no `crates/` edits while one runs.

---

## Per-Task Verification Map

Filled in by the planner (task IDs `126-NN-MM`). Requirement/decision → test map:

| Req / Decision | Secure Behavior | Test Type | Automated Command | Task | File Exists | Status |
|---|---|---|---|---|---|---|
| WPATH-03 / D-01 | Deny dir under allow dir refuses on Windows; Windows-accurate error text | unit | `cargo test -p nono-sandbox-cli --bin nono policy::tests::validate_deny_overlaps` | 126-03-01, 126-03-02 | extend | ✅ |
| D-02 | No Windows-resolved built-in profile has deny-within-allow | unit | `... policy::tests::test_all_groups_no_deny_within_allow_overlap` (+ Windows sibling) | 126-04-02 | extend | ✅ |
| D-03 / D-19 / D-20 | Every launch path (direct, supervised, manifest, daemon, hook, why) routes through the shared check | structural + typestate | `... launch_paths_route_through_deny_check` | 126-05-01, 126-05-02, 126-05-03, 126-08-01, 126-09-01 | ❌ W0 | ✅ |
| D-05..D-07 / D-22 | File grant under / equal to deny refuses; override lifts; spike artifact | unit (Windows + `cross test`) | `... policy::tests::file_grant_inside_denied_dir_is_refused` | 126-03-01, 126-03-03 | ❌ W0 | ✅ |
| WPATH-01 / D-08 / D-12 | Case / `\\?\` / 8.3 / junction / UNC spellings caught at every deny-matching site | unit + class | `... deny_matching_sites_agree_on_windows_spellings` | 126-01-01, 126-04-01, 126-04-02 | ❌ W0 | ✅ |
| D-09 / D-18 | ADS, `C:foo`, device/NT namespaces, `~N`, allow-side globs rejected at load | unit | `... profile::tests::path_pattern_` | 126-02-01 | ❌ W0 | ✅ |
| D-10 / D-11 | Glob expanded; literal-prefix root under allow refuses | unit | `... policy::tests::glob_deny_` | 126-02-02, 126-02-03 | ❌ W0 | ✅ |
| WPATH-02 / D-13 / D-17 | Junction hops each deny-checked; cap 40 fails closed; non-surrogate tags plain | unit | `cargo test -p nono-sandbox path::` | 126-01-02 | ❌ W0 | ✅ |
| D-14 / D-21 | Unpaired-surrogate argv reaches UTF-16 command line; daemon refuses non-representable | unit | `cargo test -p nono-sandbox-cli --bin nono command_line_` | 126-06-01, 126-06-02, 126-09-01 | ❌ W0 | ✅ |
| D-15 | `PWD` rewritten, `=X:` pruned, on every env builder; `resolved_workdir` ignores `PWD` on Windows | unit | `... build_child_env` / `resolved_workdir` | 126-07-01, 126-07-02, 126-08-02 | ❌ W0 | ✅ |
| D-16 | `copy_path` keeps read-only attr; no source explicit ACE | unit (Windows) | `cargo test -p nono-sandbox-cli --bin nono package_cmd::` | 126-07-03 | ❌ W0 | ✅ |
| SC1 end to end | glob deny not evaded (case/8.3/ADS/`\\?\`/drive-relative/junction) | integration | `cargo test -p nono-sandbox-cli --test deny_overlap_run` | 126-03-03, 126-05-03 | extend | ✅ |

*Status: ⬜ pending · ✅ green · ❌ red · ⚠️ flaky*

---

## Wave 0 Requirements

- [x] All new tests listed above, RED first
- [x] Junction fixture helper reachable from both `nono` and `nono-cli` tests
- [x] `126-SPIKE-2019.md` and `126-D04-FINDING.md` artifacts

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| Broker / PTY arm launch refuses on overlap from a real console | D-03 | broker runs fail GLE=87 under git-bash | From PowerShell: `nono run --allow <dir> --deny <dir>\sub -- cmd /c echo` → refusal with conflict list |
| Optional live AppContainer read-deny probe | D-23 | needs a real AppContainer launch | Probe before publishing the D-04 doc fix (follow-up) |

---

## Validation Sign-Off

- [x] All tasks have `<automated>` verify or Wave 0 dependencies
- [x] Sampling continuity: no 3 consecutive tasks without automated verify
- [x] Wave 0 covers all MISSING references
- [x] No watch-mode flags
- [x] Feedback latency < 120s
- [x] `nyquist_compliant: true` set in frontmatter

**Approval:** gates run 2026-10-21 (see 126-10-SUMMARY.md)
