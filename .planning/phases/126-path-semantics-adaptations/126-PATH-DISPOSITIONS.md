# Phase 126: Path-semantics dispositions

Vocabulary from 125 D-03: ABSORB / ADAPTED / ALREADY PRESENT / ALREADY SAFE / SKIP / DEFER. Each row is backed by a symbol-level read from the plan SUMMARYs.

## Upstream items

| Item | Disposition | Evidence (file, symbol, plan) |
|------|-------------|-------------------------------|
| #1580 glob deny entries | ADAPTED (built from scratch; the fork had no glob support, a `*` in a deny entry was a silent inert literal). D-18, D-09..D-12 | `crates/nono-cli/src/deny_model.rs` `DenySet`, `GlobDenyRoot`, `split_literal_prefix`; `policy::add_deny_entry` with bounded expansion; `profile::validate_profile_path_patterns`; plan 02. Overlap refusal for glob roots in `validate_deny_overlaps`; plan 03. |
| #2019 file grant defeats deny | ADAPTED. D-05, D-06, D-07 (see 126-SPIKE-2019.md). Diverges from upstream `EffectiveDenyPolicy`/`AppliedBypass` "grant wins, recorded": the fork refuses to start, `bypass_protection` is the only lift (explicit over implicit) | `deny_model::grant_overlaps_deny`, `validate_deny_overlaps` (Linux and Windows), `policy::tests::file_grant_inside_denied_dir_is_refused`; plan 03 |
| #1776 reparse/symlink hops | ADAPTED. D-13 as amended by D-17: the rule is the name-surrogate bit only; AppExecLink is a plain file; SYMLINK/MOUNT_POINT followed hop by hop with cap 40 (`MAX_SYMLINK_HOPS`), exceeding the cap fails closed; other name-surrogate tags fail closed. The operator's post-research amendment (D-17) struck AppExecLink from D-13 | `nono::collect_link_hops`, `classify_reparse_tag`, `ReparseKind`; plan 01 (prefix/root fix in plan 03, commit a6312d23); consumed by `validate_deny_overlaps` per hop; plan 03 |
| #1521 non-UTF-8 argv | ADAPTED. D-14 plus D-21 daemon refusal | `RunArgs.command`/`WrapArgs.command` are `Vec<OsString>`; `quote_windows_arg_wide`, `build_command_line`, `build_broker_command_line` on raw u16; `command_display::display_argv_escaped`; plan 06. Daemon: `agent_cli::build_launch_payload` refuses non-UTF-8 naming `cmd[index]`; plan 09. Residual: `Sandbox::validate_windows_command_args` (core) still sees a lossy view for pre-launch validation only. |
| #1564 PWD / drive cwd env | ADAPTED. D-15 plus F-4 | `child_env::finalize_child_cwd_env`, `build_child_env_from`; `resolved_workdir` ignores `PWD` on Windows; plan 07. Daemon child gets the same finalizer and explicit cwd; plan 08. |
| #1807 copy_path ACE/attribute carry | ALREADY SAFE with guard test (D-16). Measured with icacls: a source ACE (`BUILTIN\Guests:(R)`) is not carried to the destination; read-only/hidden attributes survive; overwrite of a read-only destination fails and keeps old content. No production change | `package_cmd` `copy_path` tests; plan 07 |

## Post-research decisions and their plans

| Decision | Content | Implementing plan |
|----------|---------|-------------------|
| D-17 | AppExecLink is a plain file; name-surrogate bit only; cap 40 | 01 (classifier), 03 (consumption) |
| D-18 | Globs are deny-only; allow-side metacharacters rejected at load | 02 |
| D-19 | F-1: `--config` manifest `filesystem.deny` honoured on every platform | 05 |
| D-20 | F-2: daemon resolves policy-group denies, mints `ValidatedCaps`, explicit env and cwd | 08 |
| D-21 | Daemon argv: refuse non-representable (UTF-8) | 09 |
| D-22 | More-restrictive defaults: equality flagged, user-intent exact file grants refuse (group-sourced dropped), ASCII fold with no new windows-sys feature, UNC compared case-folded | 01, 03, 04 |
| D-23 | D-04 finding recorded for the operator, not fixed | 10 (126-D04-FINDING.md) |

## Research findings F-1..F-11

| F | Handling |
|---|----------|
| F-1 manifest deny dropped | Fixed (plan 05) |
| F-2 daemon resolves no denies; child inherits daemon env/cwd | Check and env/cwd fixed (plan 08). Full env sanitization of the daemon child (T-126-08-05, daemon child inherits the whole daemon environment) is NOT done: operator call |
| F-3 `env::vars()` panics on non-Unicode | Fixed (plan 07: `vars_os`, drop non-Unicode pairs) |
| F-4 `resolved_workdir` prefers `PWD` | Fixed on Windows (plan 07) |
| F-5 no glob support | Built (plan 02) |
| F-6 dir grant equal to deny not flagged | Flagged now, on Linux and Windows (plan 03) |
| F-7 AppExecLink not name-surrogate | Applied via D-17 (plan 01) |
| F-8 D-04 over-claim | Recorded for the operator (126-D04-FINDING.md), not fixed |
| F-9 `nono why` comments stale | Comments corrected, `FILESYSTEM_DENY_ENFORCED` unchanged (plan 04) |
| F-10 `CopyFileExW` ADS / read-only destination | Guard tests (plan 07) |
| F-11 three divergent case-insensitive compares | Consolidated into `nono::paths_start_with` / `paths_eq` (plan 01, sites in plan 04) |

## Gaps recorded

- Built-in profile sweep (plan 04) is a static data proof (0 conflicts across all built-in profiles); no live launches; glob denies reduced to their literal root.
- `cross clippy ... --all-targets` fails on dead code in `crates/nono-cli/tests/boundary_pointer_banner.rs` (last touched phase 119). Pre-existing, not this phase.
- macOS evidence is compile-only plus reasoning.
