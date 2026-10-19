//! Dynamic token expansion for profile filesystem path lists (PROF-02b, Phase 110 Plan 02).
//!
//! Ported from upstream `d4927f95` (#1298), which upstream carries under its own
//! per-command sandbox subsystem (see CONTEXT.md D-01/D-02 for the full finding and exact
//! upstream source path). This fork does not have that subsystem (upstream introduced it in
//! v0.65.0, PR #1105). `expand_dynamic_tokens` is copied here verbatim as a standalone,
//! fork-owned module (not nested under any absent-subsystem module path) so both the Unix and
//! non-Unix `cfg` arms in `capability_ext.rs` resolve without pulling that subsystem forward.
//!
//! **MANDATORY v3.7 reconciliation note (D-02):** `expand_dynamic_tokens` is ported here as a
//! fork-owned, standalone copy — deliberately NOT nested under any module path belonging to
//! upstream's per-command sandbox subsystem (that subsystem does not exist in this fork and
//! must not be created as a side effect of this phase). When v3.7 (Windows Tool-Sandbox Parity)
//! eventually absorbs that subsystem, it MUST reconcile this early-arriving copy (adopt this
//! module's implementation as the shared one, or replace it and delete `dynamic_tokens.rs`)
//! rather than silently introducing a second, divergent copy of the same git-token logic.
//!
//! **Phase 124 (UNIXP-02, upstream `1a089f84`, GHSA-222m) write-scope gate:** a path value
//! read out of a git config file (`@git:hooks-path`, `@git:config-files` and the include
//! targets they follow) is attacker-chosen if the sandboxed agent can write that file. Such a
//! value is withheld (a `warn`, never fatal): omitted from grant lists, kept in deny lists.
//! "Agent-writable" is decided by exactly one predicate, `HookWriteScope::pin_requirement`
//! (per symlink hop, component-wise, an undeterminable origin counts as writable) - the same
//! one that decides session-hook pinning. `resolve_write_scope` computes the write-root
//! snapshot once, before any token is expanded for real, and iterates it to a bounded fixed
//! point so list order and token-derived grants (e.g. `@git:toplevel-parent`) cannot hide a
//! writable origin.
//!
//! **Phase 124 (UNIXP-02, GHSA-7cwr) git spawn hardening:** every git the supervisor spawns
//! comes from the single `git::git_command` constructor (absolute, non-agent-writable PATH
//! entries only; all `GIT_*` variables scrubbed before any seam `.env()`), and
//! `@git:common-dir`, `@git:worktree` and `@git:toplevel-parent` are checked by
//! `git::validate_git_redirect` against the canonical workdir. ADAPTED: upstream's
//! `resolve_git_dir` / `verify_worktree_backlink` (#1780) are intentionally not ported.
//! Config is read with `git config -z` and parsed as NUL-delimited records, so a config value
//! containing newlines or tabs cannot forge a second entry (GHSA-222m review CR-01). The v3.7
//! note above still applies.
//!
//! Profile authors can place a sentinel like `@<provider>:<query>` in any top-level
//! `filesystem.allow`/`read`/`write`/etc. path list. At launch time, the token is replaced with
//! one or more concrete paths produced by the named provider — letting profiles cover
//! user-specific state (e.g. paths referenced by the user's git config) without enumerating
//! every per-user dotfile location in the shipped profile.
//!
//! Token format: `@<provider>:<query>`.
//! - `<provider>` is a lowercase alphanumeric identifier (no `:` or spaces).
//! - `<query>` is provider-specific and may contain hyphens, slashes, etc.
//! - Anything not starting with `@` is left untouched.
//! - `@` strings without a `:` are passed through as literal paths.
//!
//! Adapted from the kipz/nono `develop` branch `profile::dynamic_providers`.

// Only the Unix (linux/macos) arm of `capability_ext.rs`'s cfg split imports and calls into
// this module's production code (D-01) — the non-Unix arm uses a local no-op fallback that
// never references these items. On a non-Unix build this whole module (outside its own
// `#[cfg(test)]` suite, which does exercise every item) is therefore legitimately unreachable
// from production code, not neglected code — same idiom as `session.rs`'s
// `#![cfg_attr(target_os = "windows", allow(dead_code))]`.
#![cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]

use crate::hook_integrity::{HookWriteScope, PinRequirement};
use nono::{CapabilitySet, NonoError, Result};
use std::path::{Path, PathBuf};

/// Which kind of list a token expansion feeds (D-18).
///
/// A value dropped because its origin config file is agent-writable is
/// omitted from grant lists, but KEPT in deny lists: an extra deny is safe,
/// dropping a deny would fail open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenListKind {
    Grant,
    Deny,
}

/// A value that was withheld because its origin config file is writable by
/// the sandboxed agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DroppedValue {
    pub token: String,
    pub value: String,
    pub origin: String,
    pub reason: String,
}

/// The values a token expanded to, plus the values withheld from them.
#[derive(Debug, Default)]
pub(crate) struct TokenOutcome {
    pub values: Vec<String>,
    pub dropped: Vec<DroppedValue>,
}

/// Maximum number of passes `resolve_write_scope` makes before failing closed.
const MAX_SCOPE_PASSES: usize = 4;

/// The single "is this config origin agent-writable" decision for this module.
///
/// Delegates entirely to [`HookWriteScope::pin_requirement`], the same
/// predicate that decides session-hook pinning, so the two trust decisions
/// cannot drift apart. `NotRequired` is the only non-writable answer: both
/// `UnderWritableRoot` and `Undetermined` (a missing, relative or
/// unresolvable origin) count as writable. Returns the reason when writable.
fn origin_is_agent_writable(scope: &HookWriteScope, origin: &Path) -> Option<String> {
    match scope.pin_requirement(origin) {
        PinRequirement::NotRequired => None,
        PinRequirement::UnderWritableRoot(root) => Some(format!(
            "the config file is under the agent-writable root {}",
            root.display()
        )),
        PinRequirement::Undetermined(why) => Some(format!(
            "whether the config file is agent-writable could not be determined, \
             so it is treated as writable ({why})"
        )),
    }
}

/// Compute the agent write-scope snapshot (D-19).
///
/// The snapshot is the set of roots the agent can write: group and workdir
/// grants already in `base_caps`, `extra_write_roots` (literal profile and CLI
/// write grants), and the outputs of every dynamic token that appears in a
/// write-granting list (`token_write_lists`). It is computed ONCE, before any
/// token is expanded for real, so list order cannot hide a writable origin.
pub(crate) fn resolve_write_scope(
    workdir: &Path,
    base_caps: &CapabilitySet,
    extra_write_roots: &[PathBuf],
    token_write_lists: &[&[String]],
) -> Result<HookWriteScope> {
    let mut seed = HookWriteScope::from_capabilities(workdir, base_caps);
    seed.extend(extra_write_roots);
    resolve_write_scope_with(seed, workdir, token_write_lists, |entries, scope| {
        Ok(expand_entries(entries, Some(workdir), scope)?.values)
    })
}

/// Resolve a token output (which may be relative or use `~`/`$VAR`) to a
/// scope root, the same way profile path entries are resolved.
fn snapshot_root_path(entry: &str, workdir: &Path) -> Result<PathBuf> {
    let expanded = crate::profile::expand_vars(&crate::policy::expand_env_vars(entry), workdir)?;
    if expanded.is_absolute() {
        Ok(expanded)
    } else {
        Ok(workdir.join(expanded))
    }
}

/// Seam for [`resolve_write_scope`]: iterate `expand` over the token entries
/// of `token_write_lists` to a bounded fixed point.
///
/// Each pass expands against a copy of the scope as it stood at the start of
/// the pass, so within a pass the result does not depend on list order; the
/// loop stops when a pass adds no new root. Passes that keep growing past
/// [`MAX_SCOPE_PASSES`] fail closed.
fn resolve_write_scope_with<F>(
    seed: HookWriteScope,
    workdir: &Path,
    token_write_lists: &[&[String]],
    mut expand: F,
) -> Result<HookWriteScope>
where
    F: FnMut(&[String], &HookWriteScope) -> Result<Vec<String>>,
{
    let mut scope = seed;
    for _ in 0..MAX_SCOPE_PASSES {
        let pass_scope = scope.clone();
        let mut grew = false;
        for list in token_write_lists {
            let tokens: Vec<String> = list
                .iter()
                .filter(|entry| parse_token(entry).is_some())
                .cloned()
                .collect();
            if tokens.is_empty() {
                continue;
            }
            let mut roots = Vec::new();
            for entry in expand(&tokens, &pass_scope)? {
                roots.push(snapshot_root_path(&entry, workdir)?);
            }
            if scope.extend(&roots) {
                grew = true;
            }
        }
        if !grew {
            return Ok(scope);
        }
    }
    Err(NonoError::ProfileParse(format!(
        "the agent write-scope for dynamic tokens did not settle after {MAX_SCOPE_PASSES} \
         passes; refusing to trust any git config file origin"
    )))
}

/// Render the warning emitted for a dropped value (D-12d).
fn drop_warning(dropped: &DroppedValue) -> String {
    format!(
        "dynamic token '@{}' value '{}' from git config file '{}' withheld: {}",
        dropped.token, dropped.value, dropped.origin, dropped.reason
    )
}

/// True when `entry` is a dynamic-provider token (`@<provider>:<query>`).
pub(crate) fn is_dynamic_token(entry: &str) -> bool {
    parse_token(entry).is_some()
}

/// Parse a profile path entry as a dynamic-provider token.
///
/// Returns `Some((provider, query))` for strings of the shape
/// `@<provider>:<query>`. Returns `None` for everything else, including
/// `@` strings that lack a `:` (treated as literal paths).
fn parse_token(s: &str) -> Option<(&str, &str)> {
    let rest = s.strip_prefix('@')?;
    let (provider, query) = rest.split_once(':')?;
    Some((provider, query))
}

pub(super) mod git {
    use super::{origin_is_agent_writable, DroppedValue, HookWriteScope, TokenOutcome};
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use nono::{NonoError, Result};

    /// Paths extracted from `git config --list --show-origin --show-scope`,
    /// split by filesystem type so the consumer (a profile) can route each
    /// kind to the right capability list — `files` into `fs_read_file`
    /// and `dirs` into `fs_read`.
    ///
    /// `core.hooksPath` is the only directory-typed expansion today;
    /// every other path-valued knob points at a single file.
    ///
    /// `files` includes both the config files git actually read in the current
    /// context and the declared targets of every `include.path` and
    /// `includeIf.*.path` directive in trusted scopes, regardless of whether
    /// the condition currently fires. An `includeIf` whose condition is false
    /// right now (e.g. `hasconfig:remote.*.url` against a repo that has no
    /// matching remote yet) contributes its target to `files` so that a later
    /// git operation that makes the condition fire can still read it.
    #[derive(Debug, Default, PartialEq, Eq)]
    pub(super) struct GitConfigPaths {
        pub files: Vec<String>,
        pub dirs: Vec<String>,
    }

    /// Environment variables removed from every spawned git, in addition to
    /// the blanket `GIT_` prefix scrub in [`git_command`].
    const SCRUBBED_GIT_VARS: [&str; 8] = [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
        "GIT_EXEC_PATH",
        "GIT_CEILING_DIRECTORIES",
    ];

    /// Build the ONE `git` command used by every reader in this module
    /// (GHSA-7cwr). The binary is resolved to an absolute path over the
    /// supervisor's PATH minus agent-writable and non-absolute entries, and
    /// every inherited `GIT_*` variable is removed BEFORE the caller (or a
    /// test seam) applies any `.env()` of its own.
    pub(super) fn git_command(cwd: Option<&Path>, scope: &HookWriteScope) -> Result<Command> {
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let git = resolve_git_binary(&path_var, scope)?;
        let mut cmd = Command::new(git);
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                cmd.env_remove(&name);
            }
        }
        for name in SCRUBBED_GIT_VARS {
            cmd.env_remove(name);
        }
        if let Some(d) = cwd {
            cmd.current_dir(d);
        }
        Ok(cmd)
    }

    /// Resolve `git` to an absolute path over the safe entries of `path_var`.
    ///
    /// An entry is safe when it is non-empty, absolute, and not writable by
    /// the sandboxed agent (the same predicate as hook pinning). Anything else
    /// is skipped, so an empty or relative entry cannot resolve against the
    /// agent-controlled working directory, and an agent-writable directory
    /// cannot supply a `git` that would run unsandboxed in the supervisor.
    pub(super) fn resolve_git_binary(path_var: &OsStr, scope: &HookWriteScope) -> Result<PathBuf> {
        let safe: Vec<PathBuf> = std::env::split_paths(path_var)
            .filter(|entry| !entry.as_os_str().is_empty() && entry.is_absolute())
            .filter(|entry| origin_is_agent_writable(scope, entry).is_none())
            .collect();
        let Some(anchor) = safe.first().cloned() else {
            return Err(NonoError::ProfileParse(
                "no absolute, non-agent-writable PATH entry to resolve git from; \
                 refusing to run git for @git tokens"
                    .to_string(),
            ));
        };
        let joined = std::env::join_paths(&safe)
            .map_err(|e| NonoError::ProfileParse(format!("cannot rebuild a safe PATH: {e}")))?;
        let resolved = which::which_in("git", Some(joined), anchor)
            .map_err(|e| NonoError::ProfileParse(format!("git not found on a safe PATH: {e}")))?;
        if !resolved.is_absolute() {
            return Err(NonoError::ProfileParse(format!(
                "resolved git path '{}' is not absolute",
                resolved.display()
            )));
        }
        Ok(resolved)
    }

    /// Build a git command or warn and report git as unavailable. A missing
    /// safe git yields no expansion (fewer grants), never an unsafe spawn.
    fn spawn_command(cwd: Option<&Path>, scope: &HookWriteScope) -> Option<Command> {
        match git_command(cwd, scope) {
            Ok(cmd) => Some(cmd),
            Err(e) => {
                tracing::warn!("@git dynamic token not expanded: {e}");
                None
            }
        }
    }

    fn canonical(path: &Path, what: &str) -> std::result::Result<PathBuf, String> {
        path.canonicalize()
            .map_err(|e| format!("cannot canonicalize the {what} '{}': {e}", path.display()))
    }

    /// Rule 1: the canonical workdir must be the canonical toplevel or below
    /// it. Returns the canonical toplevel.
    fn validate_toplevel_ancestry(
        workdir: &Path,
        toplevel: &Path,
    ) -> std::result::Result<PathBuf, String> {
        let workdir = canonical(workdir, "workdir")?;
        let toplevel = canonical(toplevel, "git toplevel")?;
        if workdir.starts_with(&toplevel) {
            Ok(toplevel)
        } else {
            Err(format!(
                "git toplevel '{}' is not the workdir '{}' or one of its ancestors",
                toplevel.display(),
                workdir.display()
            ))
        }
    }

    /// Post-resolution check (GHSA-7cwr, ADAPTED from upstream #1780): the
    /// toplevel and common dir that `git rev-parse` returned must belong to
    /// the workdir's own repository.
    ///
    /// Rule 1: workdir is within toplevel. Rule 2: the common dir is within
    /// `<toplevel>/.git`, or some `<common>/worktrees/*/gitdir` file names
    /// `<toplevel>/.git` (a genuine linked worktree). The comparison is
    /// against the canonical workdir's own toplevel and the lexical
    /// `<toplevel>/.git`, never against a pointer the repository supplies, so
    /// a planted `.git` symlink or `gitdir:` file cannot vouch for itself.
    pub(super) fn validate_git_redirect(
        workdir: &Path,
        toplevel: &Path,
        common_dir: &Path,
    ) -> std::result::Result<(), String> {
        let toplevel = validate_toplevel_ancestry(workdir, toplevel)?;
        let common = canonical(common_dir, "git common dir")?;
        let dot_git = toplevel.join(".git");
        if common.starts_with(&dot_git) {
            return Ok(());
        }
        if let Ok(entries) = std::fs::read_dir(common.join("worktrees")) {
            for entry in entries.flatten() {
                let Ok(content) = std::fs::read_to_string(entry.path().join("gitdir")) else {
                    continue;
                };
                if let Ok(backlink) = Path::new(content.trim()).canonicalize() {
                    if backlink == dot_git {
                        return Ok(());
                    }
                }
            }
        }
        Err(format!(
            "git common dir '{}' is outside the workdir repository '{}' and no \
             worktrees/*/gitdir entry links back to '{}'",
            common.display(),
            toplevel.display(),
            dot_git.display()
        ))
    }

    /// Run `git rev-parse --show-toplevel` from `cwd` (or the process cwd when
    /// `None`) and return the repo root, or `None` when the directory is not
    /// inside a git repository (or git is absent).
    fn git_toplevel(cwd: Option<&Path>, scope: &HookWriteScope) -> Option<PathBuf> {
        let mut cmd = spawn_command(cwd, scope)?;
        cmd.args(["rev-parse", "--show-toplevel"]);
        let output = cmd.output().ok()?;
        if !output.status.success() {
            return None;
        }
        let s = std::str::from_utf8(&output.stdout).ok()?.trim();
        if s.is_empty() {
            return None;
        }
        Some(PathBuf::from(s))
    }

    /// Invoke `git config --list --show-origin --show-scope` and return
    /// the file-typed paths the git binary needs to read at startup.
    ///
    /// `workdir` is used as the git working directory when provided, so that
    /// `hasconfig:` includeIf rules resolve against the correct repository
    /// instead of the process cwd.
    ///
    /// See [`read_hooks_path`] for directory-typed paths.
    ///
    /// Returns an empty list if `git` is absent or exits non-zero.
    ///
    /// Values read from a config file the agent can write (per `scope`) are
    /// withheld and reported in [`TokenOutcome::dropped`].
    pub(crate) fn read_files(
        workdir: Option<&Path>,
        scope: &HookWriteScope,
    ) -> Result<TokenOutcome> {
        let cwd = git_toplevel(workdir, scope);
        let (paths, dropped) = run(cwd.as_deref(), None, scope)?;
        Ok(TokenOutcome {
            values: paths.files,
            dropped,
        })
    }

    /// Invoke `git config --list --show-origin --show-scope` and return
    /// the directory-typed paths the git binary needs to read (today: just
    /// `core.hooksPath` if set in the `global` or `system` scope).
    ///
    /// `workdir` is used as the git working directory when provided.
    ///
    /// Returned paths are intended for `fs_read` lists.
    pub(crate) fn read_hooks_path(
        workdir: Option<&Path>,
        scope: &HookWriteScope,
    ) -> Result<TokenOutcome> {
        let cwd = git_toplevel(workdir, scope);
        let (paths, dropped) = run(cwd.as_deref(), None, scope)?;
        Ok(TokenOutcome {
            values: paths.dirs,
            dropped,
        })
    }

    /// Return the path to the git common directory (`.git` or the main repo's
    /// `.git` when running inside a worktree).
    ///
    /// `workdir` is used as the starting directory for `git rev-parse`, so
    /// that `@git:common-dir` resolves correctly when the `--workdir` passed
    /// into `from_profile` differs from the process cwd.
    ///
    /// In a regular repo this is `.git` (relative). In a worktree it is an
    /// absolute path pointing to the main repo's `.git`. Either form is
    /// suitable for `fs_write`/`fs_read` path lists — relative paths are
    /// resolved against `$WORKDIR` by `resolve_policy_path`.
    ///
    /// Returns an empty list when git is absent, the command fails, or the
    /// process is not inside a git repository.
    pub(crate) fn read_common_dir(
        workdir: Option<&Path>,
        scope: &HookWriteScope,
    ) -> Result<TokenOutcome> {
        let Some(workdir) = effective_workdir(workdir) else {
            return Ok(TokenOutcome::default());
        };
        let Some(toplevel) = git_toplevel(Some(&workdir), scope) else {
            return Ok(TokenOutcome::default());
        };
        let mut out = TokenOutcome::default();
        for value in run_common_dir(Some(&toplevel), scope)? {
            let absolute = if Path::new(&value).is_absolute() {
                PathBuf::from(&value)
            } else {
                toplevel.join(&value)
            };
            match validate_git_redirect(&workdir, &toplevel, &absolute) {
                Ok(()) => out.values.push(value),
                Err(reason) => out
                    .dropped
                    .push(redirect_drop("git:common-dir", value, reason)),
            }
        }
        Ok(out)
    }

    /// The directory a token is being resolved for: the profile workdir, else
    /// the process cwd.
    fn effective_workdir(workdir: Option<&Path>) -> Option<PathBuf> {
        match workdir {
            Some(d) => Some(d.to_path_buf()),
            None => std::env::current_dir().ok(),
        }
    }

    /// A value withheld by the redirect check (GHSA-7cwr).
    fn redirect_drop(token: &str, value: String, reason: String) -> DroppedValue {
        DroppedValue {
            token: token.to_string(),
            value,
            origin: "git repository discovery".to_string(),
            reason,
        }
    }

    fn parent_string(p: &str) -> Option<String> {
        Path::new(p)
            .parent()
            .and_then(|parent| parent.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// Return the main worktree root (parent of `@git:common-dir`).
    ///
    /// In a regular repo: `@git:common-dir` = `.git` → parent = `.` (repo root).
    /// In a linked worktree: `@git:common-dir` = `/abs/main/.git` → parent = `/abs/main`.
    ///
    /// Use this token in `fs_read`/`fs_write` to grant git access to the main
    /// repo root when the sandbox `--workdir` is a linked worktree.
    ///
    /// Returns an empty list when git is absent, the command fails, or the
    /// process is not inside a git repository. A common dir outside the
    /// workdir's own repository is withheld (see [`validate_git_redirect`]).
    pub(crate) fn read_main_worktree(
        workdir: Option<&Path>,
        scope: &HookWriteScope,
    ) -> Result<TokenOutcome> {
        let common = read_common_dir(workdir, scope)?;
        Ok(TokenOutcome {
            values: common
                .values
                .iter()
                .filter_map(|p| parent_string(p))
                .collect(),
            dropped: common
                .dropped
                .into_iter()
                .map(|d| {
                    let value = parent_string(&d.value).unwrap_or(d.value);
                    redirect_drop("git:worktree", value, d.reason)
                })
                .collect(),
        })
    }

    /// Test seam: run the main-worktree provider from a specific directory.
    #[cfg(test)]
    pub(super) fn read_main_worktree_in(
        cwd: &Path,
        scope: &HookWriteScope,
    ) -> Result<TokenOutcome> {
        read_main_worktree(Some(cwd), scope)
    }

    /// Return the absolute path of the current git checkout root
    /// (`git rev-parse --show-toplevel`).
    ///
    /// In both a regular repo and a linked worktree this is the toplevel of the
    /// *current* checkout, not the main worktree. Use this in `fs_read`/`fs_write`
    /// to grant access to the checkout root with a resolved absolute path.
    ///
    /// Returns an empty list when git is absent, the command fails, or the
    /// process is not inside a git repository. A toplevel that is not the
    /// workdir or one of its ancestors (e.g. via `core.worktree`) is withheld,
    /// exactly as for [`read_toplevel_parent`] (GHSA-7cwr).
    pub(crate) fn read_toplevel(
        workdir: Option<&Path>,
        scope: &HookWriteScope,
    ) -> Result<TokenOutcome> {
        let mut out = TokenOutcome::default();
        let Some(workdir_dir) = effective_workdir(workdir) else {
            return Ok(out);
        };
        for toplevel in run_toplevel(Some(&workdir_dir), scope)? {
            match validate_toplevel_ancestry(&workdir_dir, Path::new(&toplevel)) {
                Ok(_) => out.values.push(toplevel),
                Err(reason) => out
                    .dropped
                    .push(redirect_drop("git:toplevel", toplevel, reason)),
            }
        }
        Ok(out)
    }

    /// Return the parent directory of the current git checkout root.
    ///
    /// Used for `git worktree add ../sibling`: the new worktree is created
    /// adjacent to the current checkout, so its parent directory must be
    /// writable.
    ///
    /// Returns an empty list when git is absent, the command fails, or the
    /// process is not inside a git repository. A toplevel that is not the
    /// workdir or one of its ancestors (e.g. via `core.worktree`) is withheld.
    pub(crate) fn read_toplevel_parent(
        workdir: Option<&Path>,
        scope: &HookWriteScope,
    ) -> Result<TokenOutcome> {
        let mut out = TokenOutcome::default();
        let Some(workdir_dir) = effective_workdir(workdir) else {
            return Ok(out);
        };
        for toplevel in run_toplevel(Some(&workdir_dir), scope)? {
            let Some(parent) = parent_string(&toplevel) else {
                continue;
            };
            match validate_toplevel_ancestry(&workdir_dir, Path::new(&toplevel)) {
                Ok(_) => out.values.push(parent),
                Err(reason) => {
                    out.dropped
                        .push(redirect_drop("git:toplevel-parent", parent, reason))
                }
            }
        }
        Ok(out)
    }

    fn run_toplevel(cwd: Option<&Path>, scope: &HookWriteScope) -> Result<Vec<String>> {
        let Some(mut cmd) = spawn_command(cwd, scope) else {
            return Ok(vec![]);
        };
        cmd.args(["rev-parse", "--show-toplevel"]);
        let output = match cmd.output() {
            Ok(o) if o.status.success() => o,
            _ => return Ok(vec![]),
        };
        let path = std::str::from_utf8(&output.stdout)
            .unwrap_or("")
            .trim()
            .to_string();
        if path.is_empty() {
            return Ok(vec![]);
        }
        Ok(vec![path])
    }

    /// Test seam: run the toplevel provider from a specific directory.
    #[cfg(test)]
    pub(super) fn read_toplevel_in(cwd: &Path, scope: &HookWriteScope) -> Result<TokenOutcome> {
        read_toplevel(Some(cwd), scope)
    }

    /// Test seam: run the toplevel-parent provider from a specific directory.
    #[cfg(test)]
    pub(super) fn read_toplevel_parent_in(
        cwd: &Path,
        scope: &HookWriteScope,
    ) -> Result<TokenOutcome> {
        read_toplevel_parent(Some(cwd), scope)
    }

    fn run_common_dir(cwd: Option<&Path>, scope: &HookWriteScope) -> Result<Vec<String>> {
        let Some(mut cmd) = spawn_command(cwd, scope) else {
            return Ok(vec![]);
        };
        cmd.args(["rev-parse", "--git-common-dir"]);
        let output = match cmd.output() {
            Ok(o) if o.status.success() => o,
            _ => return Ok(vec![]),
        };
        let path = std::str::from_utf8(&output.stdout)
            .unwrap_or("")
            .trim()
            .to_string();
        if path.is_empty() {
            return Ok(vec![]);
        }
        Ok(vec![path])
    }

    /// Test seam: run the common-dir provider from a specific directory.
    #[cfg(test)]
    pub(super) fn read_common_dir_in(cwd: &Path, scope: &HookWriteScope) -> Result<TokenOutcome> {
        read_common_dir(Some(cwd), scope)
    }

    /// Test seam: parse a known-fixture global config and return the
    /// files+dirs split.
    #[cfg(test)]
    pub(super) fn read_paths_with_global(global_config: &Path) -> Result<GitConfigPaths> {
        Ok(run(None, Some(global_config), &HookWriteScope::default())?.0)
    }

    /// Test seam: run the provider with both a specific cwd and a fixed
    /// global config path.
    #[cfg(test)]
    pub(super) fn read_paths_in(
        cwd: &Path,
        global_config: Option<&Path>,
    ) -> Result<GitConfigPaths> {
        Ok(run(Some(cwd), global_config, &HookWriteScope::default())?.0)
    }

    fn run(
        cwd: Option<&Path>,
        global_config_override: Option<&Path>,
        scope: &HookWriteScope,
    ) -> Result<(GitConfigPaths, Vec<DroppedValue>)> {
        let Some(mut cmd) = spawn_command(cwd, scope) else {
            return Ok((GitConfigPaths::default(), Vec::new()));
        };
        cmd.args(["config", "-z", "--list", "--show-origin", "--show-scope"]);
        // Test seams are applied AFTER the GIT_* scrub in `git_command`.
        let seam = global_config_override.map(Path::to_path_buf);
        #[cfg(test)]
        let seam = seam.or_else(super::test_seam::current_global);
        if let Some(path) = seam {
            cmd.env("GIT_CONFIG_GLOBAL", path);
            cmd.env("GIT_CONFIG_SYSTEM", "/dev/null");
        }
        let output = match cmd.output() {
            Ok(o) => o,
            Err(_) => return Ok((GitConfigPaths::default(), Vec::new())),
        };
        if !output.status.success() {
            return Ok((GitConfigPaths::default(), Vec::new()));
        }
        let stdout = String::from_utf8(output.stdout)
            .map_err(|e| NonoError::ProfileParse(format!("git config produced non-UTF-8: {e}")))?;
        Ok(parse_paths_with_drops(&stdout, scope))
    }

    /// One entry of `git config -z --list --show-origin --show-scope`.
    struct ConfigEntry<'a> {
        scope: &'a str,
        origin: &'a str,
        key: &'a str,
        /// Empty for a key written without a value.
        value: &'a str,
    }

    /// Scope tokens git can print with `--show-scope`.
    const KNOWN_SCOPES: &[&str] = &["system", "global", "local", "worktree", "command"];

    /// Split the NUL-delimited output of
    /// `git config -z --list --show-origin --show-scope` into entries.
    ///
    /// Layout (verified against git 2.39 and 2.54): each entry is
    /// `<scope> NUL <origin> NUL <key> [LF <value>] NUL`. A value may itself
    /// contain LF and TAB, so values are never split on those characters; a
    /// NUL cannot occur inside any field. Anything that does not fit this
    /// shape (unterminated record, partial triple, unknown scope, empty
    /// origin or key) ends parsing: the entries before it are returned, the
    /// remainder is discarded, and the flag is `true`. Discarding grants
    /// nothing, so this fails closed for grant lists.
    fn parse_z_records(stdout: &str) -> (Vec<ConfigEntry<'_>>, bool) {
        let mut malformed = false;
        let mut tokens: Vec<&str> = stdout.split('\0').collect();
        // `split` yields a final empty piece after the last terminator. A
        // non-empty final piece means the stream was cut mid-record.
        match tokens.pop() {
            Some("") | None => {}
            Some(_) => malformed = true,
        }
        let mut entries = Vec::new();
        let mut records = tokens.iter().copied();
        while let Some(scope) = records.next() {
            let (Some(origin), Some(kv)) = (records.next(), records.next()) else {
                // partial triple at the end of the stream
                malformed = true;
                break;
            };
            let (key, value) = kv.split_once('\n').unwrap_or((kv, ""));
            if !KNOWN_SCOPES.contains(&scope) || origin.is_empty() || key.is_empty() {
                malformed = true;
                break;
            }
            entries.push(ConfigEntry {
                scope,
                origin,
                key,
                value,
            });
        }
        (entries, malformed)
    }

    /// Parse the `-z` stdout of `git config --list --show-origin --show-scope`
    /// into a [`GitConfigPaths`] split by capability type.
    ///
    /// Only `global` and `system` scopes are kept; `local` and `worktree`
    /// are dropped (attacker-controlled per-repo `.git/config` threat model).
    #[cfg(test)]
    pub(super) fn parse_paths_from_stdout(stdout: &str, scope: &HookWriteScope) -> GitConfigPaths {
        parse_lines_with_drops(stdout, scope).0
    }

    /// Test convenience: re-encode human-readable fixture lines
    /// (`scope<TAB>origin<TAB>key=value`) as the `-z` stream the production
    /// parser consumes. Single-line values only.
    #[cfg(test)]
    pub(super) fn lines_to_z(lines: &str) -> String {
        let mut out = String::new();
        for line in lines.lines() {
            let mut parts = line.splitn(3, '\t');
            let (Some(scope), Some(origin), Some(rest)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            out.push_str(scope);
            out.push('\0');
            out.push_str(origin);
            out.push('\0');
            match rest.split_once('=') {
                Some((key, value)) => {
                    out.push_str(key);
                    out.push('\n');
                    out.push_str(value);
                }
                None => out.push_str(rest),
            }
            out.push('\0');
        }
        out
    }

    /// [`parse_paths_with_drops`] over human-readable fixture lines.
    #[cfg(test)]
    pub(super) fn parse_lines_with_drops(
        lines: &str,
        scope: &HookWriteScope,
    ) -> (GitConfigPaths, Vec<DroppedValue>) {
        parse_paths_with_drops(&lines_to_z(lines), scope)
    }

    /// Like [`parse_paths_from_stdout`], also returning the values withheld
    /// because their origin config file is writable by the agent.
    pub(super) fn parse_paths_with_drops(
        stdout: &str,
        scope: &HookWriteScope,
    ) -> (GitConfigPaths, Vec<DroppedValue>) {
        use std::collections::{BTreeSet, HashMap};

        const FILE_PATH_KEYS: &[&str] = &[
            "core.attributesfile",
            "core.excludesfile",
            "commit.template",
        ];
        const DIR_PATH_KEYS: &[&str] = &["core.hookspath"];
        const TRUSTED_SCOPES: &[&str] = &["global", "system"];

        let mut files_seen = BTreeSet::new();
        let mut dirs_seen = BTreeSet::new();
        let mut out = GitConfigPaths::default();
        let mut dropped = Vec::new();
        // Origin path -> writability reason, so each origin hits the
        // filesystem once rather than once per config line.
        let mut origin_verdicts: HashMap<String, Option<String>> = HashMap::new();

        let (entries, malformed) = parse_z_records(stdout);
        if malformed {
            tracing::warn!(
                "git config output was malformed or truncated; the remaining entries \
                 were ignored (no grants are derived from them)"
            );
        }
        for entry in entries {
            if !TRUSTED_SCOPES.contains(&entry.scope) {
                continue;
            }
            let origin = entry.origin;
            // The origin file itself is always recorded: git must be able to
            // read it. Whether its VALUES are trusted is decided below.
            let mut origin_path: Option<String> = None;
            if let Some(path) = origin.strip_prefix("file:") {
                let path = path.to_string();
                if !path.is_empty() {
                    if files_seen.insert(path.clone()) {
                        out.files.push(path.clone());
                    }
                    origin_path = Some(path);
                }
            }

            let (key, value) = (entry.key, entry.value);
            let key_lower = key.to_lowercase();
            if value.is_empty() {
                continue;
            }

            let token = if FILE_PATH_KEYS.contains(&key_lower.as_str())
                || is_include_path_key(&key_lower)
            {
                "git:config-files"
            } else if DIR_PATH_KEYS.contains(&key_lower.as_str()) {
                "git:hooks-path"
            } else {
                continue;
            };

            // UNIXP-02 / GHSA-222m: a path-valued key read from a config file
            // the agent can write is attacker-chosen. Withhold the value (and
            // do not follow include targets from that file). A value whose
            // origin is not a regular config file cannot be assessed and is
            // withheld too (fail closed).
            let verdict = match &origin_path {
                Some(path) => origin_verdicts
                    .entry(path.clone())
                    .or_insert_with(|| origin_is_agent_writable(scope, Path::new(path)))
                    .clone(),
                None => Some(format!(
                    "the value's origin '{origin}' is not a config file, so its writability \
                     cannot be assessed"
                )),
            };
            if let Some(reason) = verdict {
                dropped.push(DroppedValue {
                    token: token.to_string(),
                    value: value.to_string(),
                    origin: origin_path.unwrap_or_else(|| origin.to_string()),
                    reason,
                });
                continue;
            }

            if FILE_PATH_KEYS.contains(&key_lower.as_str()) && files_seen.insert(value.to_string())
            {
                out.files.push(value.to_string());
            } else if DIR_PATH_KEYS.contains(&key_lower.as_str())
                && dirs_seen.insert(value.to_string())
            {
                out.dirs.push(value.to_string());
            }

            // `include.path` / `includeIf.*.path` targets are folded into
            // `files` regardless of whether their condition fires, so a
            // not-yet-matching conditional include is still grantable.
            if is_include_path_key(&key_lower) && files_seen.insert(value.to_string()) {
                out.files.push(value.to_string());
            }
        }
        (out, dropped)
    }

    /// True for the keys that declare a git config include target:
    /// the unconditional `include.path` and any `includeIf.<condition>.path`.
    ///
    /// `key_lower` must already be lowercased, matching the form produced by
    /// [`parse_paths_from_stdout`].
    pub(super) fn is_include_path_key(key_lower: &str) -> bool {
        key_lower == "include.path"
            || (key_lower.starts_with("includeif.") && key_lower.ends_with(".path"))
    }
}

/// Built-in dispatcher: route `(provider, query)` to the appropriate
/// provider implementation. Returns an error for unknown providers so
/// typos and stale profile entries surface at launch rather than silently
/// producing no paths.
///
/// Only the config-derived queries (`config-files`, `hooks-path`) read values
/// out of git config files, so only they consult `scope`.
fn dispatch_token(
    provider: &str,
    query: &str,
    workdir: Option<&std::path::Path>,
    scope: &HookWriteScope,
) -> Result<TokenOutcome> {
    match provider {
        "git" => match query {
            "config-files" => git::read_files(workdir, scope),
            "hooks-path" => git::read_hooks_path(workdir, scope),
            "common-dir" => git::read_common_dir(workdir, scope),
            "worktree" => git::read_main_worktree(workdir, scope),
            "toplevel" => git::read_toplevel(workdir, scope),
            "toplevel-parent" => git::read_toplevel_parent(workdir, scope),
            other => Err(NonoError::ProfileParse(format!(
                "unknown git provider query '{other}'"
            ))),
        },
        other => Err(NonoError::ProfileParse(format!(
            "unknown dynamic-token provider '{other}'"
        ))),
    }
}

/// Expand every token in `entries`, collecting the withheld values separately.
/// Emits no diagnostics; callers decide how to surface drops.
fn expand_entries(
    entries: &[String],
    workdir: Option<&std::path::Path>,
    scope: &HookWriteScope,
) -> Result<TokenOutcome> {
    let mut out = TokenOutcome {
        values: Vec::with_capacity(entries.len()),
        dropped: Vec::new(),
    };
    for entry in entries {
        match parse_token(entry) {
            Some((provider, query)) => {
                let outcome = dispatch_token(provider, query, workdir, scope)?;
                out.values.extend(outcome.values);
                out.dropped.extend(outcome.dropped);
            }
            None => out.values.push(entry.clone()),
        }
    }
    Ok(out)
}

/// Expand every dynamic-provider token in a path list, returning the expanded
/// list. Literal paths pass through unchanged.
///
/// `workdir` is forwarded to git providers so that `@git:*` tokens resolve
/// relative to the intended working directory rather than the process cwd.
///
/// A value read from a git config file the agent can write (per `scope`) is
/// attacker-controlled and is withheld with a warning (D-12d, never fatal).
/// What "withheld" means depends on `kind` (D-18): for a `Grant` list the
/// value is omitted; for a `Deny` list it is KEPT, because an extra deny is
/// safe whereas dropping a deny would fail open.
pub(crate) fn expand_dynamic_tokens(
    entries: &[String],
    workdir: Option<&std::path::Path>,
    scope: &HookWriteScope,
    kind: TokenListKind,
) -> Result<Vec<String>> {
    let TokenOutcome {
        mut values,
        dropped,
    } = expand_entries(entries, workdir, scope)?;
    for d in &dropped {
        match kind {
            TokenListKind::Grant => {
                tracing::warn!("{}; omitted from the grant list", drop_warning(d))
            }
            TokenListKind::Deny => {
                tracing::warn!("{}; kept in the deny list", drop_warning(d))
            }
        }
    }
    if kind == TokenListKind::Deny {
        values.extend(dropped.into_iter().map(|d| d.value));
    }
    Ok(values)
}

/// Test-only replacement for pointing git at a fixture global config through
/// the process environment (which `git_command` now scrubs by design).
#[cfg(test)]
pub(crate) mod test_seam {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static GLOBAL: Mutex<Option<PathBuf>> = Mutex::new(None);

    fn slot() -> std::sync::MutexGuard<'static, Option<PathBuf>> {
        match GLOBAL.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub(crate) fn current_global() -> Option<PathBuf> {
        slot().clone()
    }

    /// While alive, `git config` runs with `path` as its only config file.
    /// Callers hold `test_env::lock_env()` for the guard's lifetime.
    pub(crate) struct GitGlobalGuard;

    impl GitGlobalGuard {
        #[must_use]
        pub(crate) fn set(path: &Path) -> Self {
            *slot() = Some(path.to_path_buf());
            Self
        }
    }

    impl Drop for GitGlobalGuard {
        fn drop(&mut self) {
            *slot() = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Render a path for use as a git-config `path = ...` value inside a
    /// hand-written fixture file. git-config's ini parser treats `\` as an
    /// escape character in unquoted values, so a native Windows path
    /// (`C:\Users\...`) written verbatim produces a "bad config line" parse
    /// error on Windows; every backslash must be doubled so the parser
    /// round-trips it back to a single backslash on read. This is a
    /// test-fixture-only concern (backslash paths never reach `dispatch_token`
    /// unescaped-through-ini on Unix, where paths use `/`).
    fn git_config_path_value(p: &std::path::Path) -> String {
        p.display().to_string().replace('\\', "\\\\")
    }

    #[test]
    fn parse_token_recognises_at_provider_colon_query() {
        assert_eq!(
            parse_token("@git:config-files"),
            Some(("git", "config-files"))
        );
        assert_eq!(parse_token("@git:hooks-path"), Some(("git", "hooks-path")));
        assert_eq!(parse_token("@git:common-dir"), Some(("git", "common-dir")));
        assert_eq!(parse_token("@git:worktree"), Some(("git", "worktree")));
        assert_eq!(parse_token("@git:toplevel"), Some(("git", "toplevel")));
        assert_eq!(
            parse_token("@git:toplevel-parent"),
            Some(("git", "toplevel-parent"))
        );
    }

    #[test]
    fn parse_token_returns_none_for_literal_paths() {
        assert_eq!(parse_token("~/.gitconfig"), None);
        assert_eq!(parse_token("/etc/passwd"), None);
        assert_eq!(parse_token("$HOME/.gitconfig"), None);
    }

    #[test]
    fn parse_token_returns_none_for_at_without_colon() {
        assert_eq!(parse_token("@something"), None);
    }

    #[test]
    fn parse_token_returns_none_for_empty_string() {
        assert_eq!(parse_token(""), None);
    }

    #[test]
    fn expand_dynamic_tokens_passes_literal_paths_through_unchanged() {
        let input = vec!["~/.gitconfig".to_string(), "/etc/static".to_string()];
        let out = expand_dynamic_tokens(&input, None, &unrelated_scope().1, TokenListKind::Grant)
            .expect("literal pass-through");
        assert_eq!(out, vec!["~/.gitconfig", "/etc/static"]);
    }

    #[test]
    fn expand_dynamic_tokens_errors_on_unknown_provider() {
        let input = vec!["@unknown:query".to_string()];
        let err = expand_dynamic_tokens(&input, None, &unrelated_scope().1, TokenListKind::Grant)
            .expect_err("unknown provider");
        assert!(format!("{err}").contains("unknown"));
    }

    #[test]
    fn expand_dynamic_tokens_errors_on_unknown_git_query() {
        let input = vec!["@git:nonsense".to_string()];
        let err = expand_dynamic_tokens(&input, None, &unrelated_scope().1, TokenListKind::Grant)
            .expect_err("unknown git query");
        assert!(format!("{err}").contains("nonsense"));
    }

    #[test]
    fn parse_paths_from_stdout_extracts_config_file_paths_into_files() {
        let (_dir, o) = origins(&[".gitconfig", ".gitconfig-work"]);
        let (_scope_dir, scope) = unrelated_scope();
        let stdout = format!(
            "\
global\tfile:{0}\tuser.name=Alice
global\tfile:{0}\tuser.email=alice@example.com
global\tfile:{1}\tcommit.template=/tmp/template
command\tcmdline:\tcore.editor=vim
global\tfile:{0}\tinclude.path=~/.gitconfig-work
",
            o[0], o[1]
        );
        let out = git::parse_paths_from_stdout(&stdout, &scope);
        assert!(out.files.contains(&o[0]));
        assert!(out.files.contains(&o[1]));
        assert!(out.dirs.is_empty(), "dirs should be empty: {:?}", out.dirs);
    }

    #[test]
    fn parse_paths_from_stdout_dedupes_repeated_file_origins() {
        let (_dir, o) = origins(&[".gitconfig"]);
        let (_scope_dir, scope) = unrelated_scope();
        let stdout = format!(
            "\
global\tfile:{0}\tuser.name=Alice
global\tfile:{0}\tuser.email=alice@example.com
global\tfile:{0}\tcore.editor=vim
",
            o[0]
        );
        let out = git::parse_paths_from_stdout(&stdout, &scope);
        let count = out.files.iter().filter(|p| **p == o[0]).count();
        assert_eq!(count, 1, "got {:?}", out.files);
    }

    #[test]
    fn parse_paths_from_stdout_ignores_non_file_origins() {
        let stdout = "\
command\tcmdline:\tcore.editor=vim
local\tblob:HEAD:.gitmodules\tsubmodule.foo.url=x
global\tstandard input:\tuser.name=Alice
";
        let (_scope_dir, scope) = unrelated_scope();
        let out = git::parse_paths_from_stdout(stdout, &scope);
        assert!(out.files.is_empty(), "got files {:?}", out.files);
        assert!(out.dirs.is_empty(), "got dirs {:?}", out.dirs);
    }

    #[test]
    fn parse_paths_from_stdout_drops_local_and_worktree_scopes() {
        let (_dir, o) = origins(&[".gitconfig", "etc-gitconfig"]);
        let (_scope_dir, scope) = unrelated_scope();
        let stdout = format!(
            "\
global\tfile:{0}\tcore.attributesFile=/home/u/.gitattributes
local\tfile:/repo/.git/config\tcore.attributesFile=/etc/passwd
worktree\tfile:/repo/.git/config.worktree\tcore.hooksPath=/etc/sudoers.d
system\tfile:{1}\tcommit.template=/etc/git-template
",
            o[0], o[1]
        );
        let out = git::parse_paths_from_stdout(&stdout, &scope);
        assert!(out.files.contains(&"/home/u/.gitattributes".to_string()));
        assert!(out.files.contains(&"/etc/git-template".to_string()));
        assert!(out.files.contains(&o[0]));
        assert!(out.files.contains(&o[1]));
        for leaked in ["/etc/passwd", "/etc/sudoers.d", "/repo/.git/config"] {
            assert!(
                !out.files.iter().any(|p| p == leaked) && !out.dirs.iter().any(|p| p == leaked),
                "untrusted-scope path leaked: {leaked} in {out:?}",
            );
        }
    }

    #[test]
    fn parse_paths_from_stdout_extracts_include_and_includeif_targets() {
        let (_dir, o) = origins(&[".gitconfig"]);
        let (_scope_dir, scope) = unrelated_scope();
        let stdout = format!(
            "\
global\tfile:{0}\tinclude.path=~/.gitconfig-common
global\tfile:{0}\tincludeif.hasconfig:remote.*.url:git@github.com:ddoghq/**.path=~/.gitconfig-ddoghq
global\tfile:{0}\tincludeif.gitdir:~/work/.path=/home/u/.gitconfig-work
global\tfile:{0}\tuser.name=Alice
",
            o[0]
        );
        let out = git::parse_paths_from_stdout(&stdout, &scope);
        assert!(
            out.files.contains(&"~/.gitconfig-common".to_string()),
            "include.path target missing from files: {:?}",
            out.files
        );
        assert!(
            out.files.contains(&"~/.gitconfig-ddoghq".to_string()),
            "hasconfig includeIf target missing from files: {:?}",
            out.files
        );
        assert!(
            out.files.contains(&"/home/u/.gitconfig-work".to_string()),
            "gitdir includeIf target missing from files: {:?}",
            out.files
        );
    }

    #[test]
    fn parse_paths_from_stdout_drops_include_targets_in_untrusted_scopes() {
        let stdout = "\
local\tfile:/repo/.git/config\tinclude.path=/etc/evil-include
worktree\tfile:/repo/.git/config.worktree\tincludeif.gitdir:/**.path=/etc/evil-worktree
";
        let (_scope_dir, scope) = unrelated_scope();
        let out = git::parse_paths_from_stdout(stdout, &scope);
        for leaked in ["/etc/evil-include", "/etc/evil-worktree"] {
            assert!(
                !out.files.iter().any(|p| p == leaked),
                "untrusted-scope include target leaked into files: {leaked:?}",
            );
        }
    }

    #[test]
    fn git_read_files_includes_non_firing_includeif_target() {
        // An includeIf whose condition does not fire in the current context
        // must still be in files, because a later git operation may make it
        // fire. The target file need not even exist for the directive to be
        // listed by `git config --list`.
        use std::io::Write;
        let tmp = tempfile::tempdir().expect("tempdir");
        let target = tmp.path().join("gitconfig-ddoghq");
        let global_cfg = tmp.path().join("gitconfig");
        {
            let mut f = std::fs::File::create(&global_cfg).expect("create global");
            writeln!(f, "[user]\n\tname = Test").expect("write user");
            writeln!(
                f,
                "[includeIf \"hasconfig:remote.*.url:git@github.com:ddoghq/**\"]\n\tpath = {}",
                git_config_path_value(&target)
            )
            .expect("write includeIf");
        }

        // No matching repo is supplied, so the hasconfig: condition cannot fire.
        let paths = git::read_paths_with_global(&global_cfg).expect("git config");

        let target_str = target.to_str().expect("utf8");
        assert!(
            paths.files.iter().any(|p| p == target_str),
            "non-firing includeIf target missing from files; got {:?}",
            paths.files
        );
    }

    #[test]
    fn is_include_path_key_matches_include_and_includeif_only() {
        assert!(git::is_include_path_key("include.path"));
        assert!(git::is_include_path_key(
            "includeif.hasconfig:remote.*.url:git@github.com:ddoghq/**.path"
        ));
        assert!(git::is_include_path_key("includeif.gitdir:~/work/.path"));
        assert!(!git::is_include_path_key("core.attributesfile"));
        assert!(!git::is_include_path_key("include.somethingelse"));
        assert!(!git::is_include_path_key("user.name"));
    }

    #[test]
    fn parse_paths_from_stdout_routes_hooks_path_to_dirs() {
        let (_dir, o) = origins(&[".gitconfig"]);
        let (_scope_dir, scope) = unrelated_scope();
        let stdout = format!(
            "\
global\tfile:{0}\tcore.hooksPath=/home/u/.githooks
global\tfile:{0}\tcore.attributesFile=/home/u/.gitattributes
",
            o[0]
        );
        let out = git::parse_paths_from_stdout(&stdout, &scope);
        assert_eq!(out.dirs, vec!["/home/u/.githooks".to_string()]);
        assert!(out.files.contains(&"/home/u/.gitattributes".to_string()));
        assert!(
            !out.files.iter().any(|p| p == "/home/u/.githooks"),
            "hooksPath leaked into files: {:?}",
            out.files
        );
    }

    #[test]
    fn git_read_paths_with_global_returns_config_file_and_path_values() {
        use std::io::Write;
        let tmp = tempfile::tempdir().expect("tempdir");
        let cfg = tmp.path().join("gitconfig");
        {
            let mut f = std::fs::File::create(&cfg).expect("create gitconfig");
            writeln!(f, "[user]\n\tname = Test").expect("write user");
            writeln!(f, "[core]\n\tattributesFile = ~/.gitattributes-test")
                .expect("write attributesFile");
        }

        let paths = git::read_paths_with_global(&cfg).expect("git config");

        let cfg_str = cfg.to_str().expect("utf8 tempdir");
        assert!(
            paths.files.iter().any(|p| p == cfg_str),
            "expected gitconfig path {cfg_str} in files, got {:?}",
            paths.files
        );
        assert!(
            paths.files.iter().any(|p| p == "~/.gitattributes-test"),
            "expected attributesFile value in files, got {:?}",
            paths.files
        );
    }

    #[test]
    fn git_read_paths_excludes_per_repo_local_config_overrides() {
        use std::io::Write;
        use std::process::Command;

        let tmp = tempfile::tempdir().expect("tempdir");
        let global_cfg = tmp.path().join("global-gitconfig");
        let global_attrs = "/tmp/global-attributes-trusted";
        let evil_attrs = "/etc/passwd";

        {
            let mut f = std::fs::File::create(&global_cfg).expect("create global");
            writeln!(f, "[user]\n\tname = Test").expect("write user");
            writeln!(f, "[core]\n\tattributesFile = {global_attrs}").expect("write attrs");
        }

        let repo = tmp.path().join("hostile-repo");
        std::fs::create_dir(&repo).expect("mkdir repo");
        let status = Command::new("git")
            .arg("init")
            .arg("--quiet")
            .current_dir(&repo)
            .status()
            .expect("git init");
        assert!(status.success(), "git init failed");
        let status = Command::new("git")
            .args(["config", "core.attributesFile", evil_attrs])
            .current_dir(&repo)
            .status()
            .expect("git config local");
        assert!(status.success(), "git config local failed");

        let paths = git::read_paths_in(&repo, Some(&global_cfg)).expect("git config provider");

        assert!(
            paths.files.iter().any(|p| p == global_attrs),
            "global attributesFile missing, got {:?}",
            paths.files
        );
        assert!(
            !paths.files.iter().any(|p| p == evil_attrs)
                && !paths.dirs.iter().any(|p| p == evil_attrs),
            "per-repo attributesFile leaked into provider output (sandbox bypass), got {paths:?}"
        );
    }

    #[test]
    fn git_read_paths_with_global_walks_include_chain() {
        use std::io::Write;
        let tmp = tempfile::tempdir().expect("tempdir");
        let cfg = tmp.path().join("gitconfig");
        let work = tmp.path().join("gitconfig-work");
        {
            let mut f = std::fs::File::create(&work).expect("create work");
            writeln!(f, "[user]\n\temail = work@example.com").expect("write work");
        }
        {
            let mut f = std::fs::File::create(&cfg).expect("create main");
            writeln!(f, "[user]\n\tname = Test").expect("write user");
            writeln!(f, "[include]\n\tpath = {}", git_config_path_value(&work))
                .expect("write include");
        }

        let paths = git::read_paths_with_global(&cfg).expect("git config");

        let cfg_str = cfg.to_str().expect("utf8");
        let work_str = work.to_str().expect("utf8");
        assert!(
            paths.files.iter().any(|p| p == cfg_str),
            "main gitconfig missing, got {:?}",
            paths.files
        );
        assert!(
            paths.files.iter().any(|p| p == work_str),
            "included gitconfig-work missing, got {:?}",
            paths.files
        );
    }

    #[test]
    fn git_read_paths_includeif_hasconfig_matches_remote() {
        use std::io::Write;
        use std::process::Command;

        let tmp = tempfile::tempdir().expect("tempdir");

        // A file included only when a ddoghq remote is present.
        let included = tmp.path().join("gitconfig-ddoghq");
        {
            let mut f = std::fs::File::create(&included).expect("create included");
            writeln!(f, "[user]\n\temail = work@ddoghq.example.com").expect("write included");
        }

        // Global config with a hasconfig:remote.*.url includeIf.
        let global_cfg = tmp.path().join("gitconfig");
        {
            let mut f = std::fs::File::create(&global_cfg).expect("create global");
            writeln!(f, "[user]\n\tname = Test").expect("write user");
            writeln!(
                f,
                "[includeIf \"hasconfig:remote.*.url:git@github.com:ddoghq/**\"]\n\tpath = {}",
                git_config_path_value(&included)
            )
            .expect("write includeIf");
        }

        // A repo with a matching remote so hasconfig: fires.
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).expect("mkdir repo");
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&repo)
            .status()
            .expect("git init");
        Command::new("git")
            .args(["remote", "add", "origin", "git@github.com:ddoghq/some-repo"])
            .current_dir(&repo)
            .status()
            .expect("git remote add");

        let paths =
            git::read_paths_in(&repo, Some(&global_cfg)).expect("git config with hasconfig");

        let included_str = included.to_str().expect("utf8");
        assert!(
            paths.files.iter().any(|p| p == included_str),
            "hasconfig:remote includeIf target missing from files; got {:?}",
            paths.files
        );
    }

    #[test]
    fn parse_paths_from_stdout_extracts_path_valued_keys() {
        let (_dir, o) = origins(&[".gitconfig"]);
        let (_scope_dir, scope) = unrelated_scope();
        let stdout = format!(
            "\
global\tfile:{0}\tcore.attributesFile=~/.gitattributes
global\tfile:{0}\tcore.excludesFile=~/.gitexcludes
global\tfile:{0}\tcore.hooksPath=~/.githooks
global\tfile:{0}\tcommit.template=~/.gitmessage
global\tfile:{0}\tuser.name=Alice
",
            o[0]
        );
        let out = git::parse_paths_from_stdout(&stdout, &scope);
        assert!(out.files.contains(&"~/.gitattributes".to_string()));
        assert!(out.files.contains(&"~/.gitexcludes".to_string()));
        assert!(out.files.contains(&"~/.gitmessage".to_string()));
        assert_eq!(out.dirs, vec!["~/.githooks".to_string()]);
    }

    #[test]
    fn git_read_common_dir_returns_dot_git_in_regular_repo() {
        use std::process::Command;
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).expect("mkdir repo");
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&repo)
            .status()
            .expect("git init");

        let result = git::read_common_dir_in(&repo, &HookWriteScope::default())
            .expect("read_common_dir")
            .values;
        assert_eq!(result, vec![".git".to_string()]);
    }

    #[test]
    fn git_read_common_dir_returns_absolute_path_in_worktree() {
        use std::process::Command;
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).expect("mkdir repo");
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&repo)
            .status()
            .expect("git init");
        Command::new("git")
            .args([
                "-c",
                "user.email=t@t.com",
                "-c",
                "user.name=T",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ])
            .current_dir(&repo)
            .status()
            .expect("git commit");

        let wt = tmp.path().join("worktree");
        Command::new("git")
            .args(["worktree", "add", wt.to_str().expect("utf8")])
            .current_dir(&repo)
            .status()
            .expect("git worktree add");

        let result = git::read_common_dir_in(&wt, &HookWriteScope::default())
            .expect("read_common_dir in worktree")
            .values;
        assert_eq!(result.len(), 1, "expected one entry, got {:?}", result);
        let common = std::path::Path::new(&result[0]);
        assert!(
            common.is_absolute(),
            "expected absolute path in worktree, got {:?}",
            result
        );
        // Both sides are canonicalized before comparing: on Windows,
        // `Path::canonicalize()` returns the `\\?\`-prefixed extended form,
        // while git's own output uses plain forward slashes — canonicalizing
        // `common` too normalizes both sides to the same representation.
        assert_eq!(
            common.canonicalize().expect("canonicalize common"),
            repo.join(".git").canonicalize().expect("canonicalize"),
        );
    }

    #[test]
    fn git_read_common_dir_returns_empty_outside_git_repo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let result = git::read_common_dir_in(tmp.path(), &HookWriteScope::default())
            .expect("read_common_dir")
            .values;
        assert!(
            result.is_empty(),
            "expected empty outside repo, got {:?}",
            result
        );
    }

    #[test]
    fn git_read_main_worktree_returns_empty_in_regular_repo() {
        use std::process::Command;
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).expect("mkdir repo");
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&repo)
            .status()
            .expect("git init");

        // In a regular repo, git rev-parse --git-common-dir returns ".git".
        // Path::new(".git").parent() yields an empty path, which we filter out.
        // The token is a no-op for regular repos; $GIT_ROOT already covers the root.
        let result = git::read_main_worktree_in(&repo, &HookWriteScope::default())
            .expect("read_main_worktree")
            .values;
        assert!(
            result.is_empty(),
            "expected empty for regular repo (no-op), got {:?}",
            result
        );
    }

    #[test]
    fn git_read_main_worktree_returns_main_repo_root_in_linked_worktree() {
        use std::process::Command;
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).expect("mkdir repo");
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&repo)
            .status()
            .expect("git init");
        Command::new("git")
            .args([
                "-c",
                "user.email=t@t.com",
                "-c",
                "user.name=T",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ])
            .current_dir(&repo)
            .status()
            .expect("git commit");

        let wt = tmp.path().join("worktree");
        Command::new("git")
            .args(["worktree", "add", wt.to_str().expect("utf8")])
            .current_dir(&repo)
            .status()
            .expect("git worktree add");

        let result = git::read_main_worktree_in(&wt, &HookWriteScope::default())
            .expect("read_main_worktree in worktree")
            .values;
        assert_eq!(result.len(), 1, "expected one entry, got {:?}", result);
        let main_root = std::path::Path::new(&result[0]);
        assert!(
            main_root.is_absolute(),
            "expected absolute path in linked worktree, got {:?}",
            result
        );
        assert_eq!(
            main_root.canonicalize().expect("canonicalize"),
            repo.canonicalize().expect("canonicalize repo"),
            "main worktree root should be the main repo directory"
        );
    }

    #[test]
    fn git_read_main_worktree_returns_empty_outside_git_repo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let result = git::read_main_worktree_in(tmp.path(), &HookWriteScope::default())
            .expect("read_main_worktree")
            .values;
        assert!(
            result.is_empty(),
            "expected empty outside repo, got {:?}",
            result
        );
    }

    #[test]
    fn git_read_toplevel_returns_absolute_path_in_regular_repo() {
        use std::process::Command;
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).expect("mkdir repo");
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&repo)
            .status()
            .expect("git init");

        let result = git::read_toplevel_in(&repo, &HookWriteScope::default())
            .expect("read_toplevel")
            .values;
        assert_eq!(result.len(), 1, "expected one entry, got {:?}", result);
        let toplevel = std::path::Path::new(&result[0]);
        assert!(
            toplevel.is_absolute(),
            "expected absolute path, got {:?}",
            result
        );
        assert_eq!(
            toplevel.canonicalize().expect("canonicalize"),
            repo.canonicalize().expect("canonicalize repo"),
        );
    }

    #[test]
    fn git_read_toplevel_returns_worktree_root_in_linked_worktree() {
        use std::process::Command;
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).expect("mkdir repo");
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&repo)
            .status()
            .expect("git init");
        Command::new("git")
            .args([
                "-c",
                "user.email=t@t.com",
                "-c",
                "user.name=T",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ])
            .current_dir(&repo)
            .status()
            .expect("git commit");
        let wt = tmp.path().join("worktree");
        Command::new("git")
            .args(["worktree", "add", wt.to_str().expect("utf8")])
            .current_dir(&repo)
            .status()
            .expect("git worktree add");

        // In a linked worktree, --show-toplevel returns the worktree dir, not the main repo.
        let result = git::read_toplevel_in(&wt, &HookWriteScope::default())
            .expect("read_toplevel in worktree")
            .values;
        assert_eq!(result.len(), 1, "expected one entry, got {:?}", result);
        assert_eq!(
            std::path::Path::new(&result[0])
                .canonicalize()
                .expect("canonicalize"),
            wt.canonicalize().expect("canonicalize wt"),
        );
    }

    #[test]
    fn git_read_toplevel_returns_empty_outside_git_repo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let result = git::read_toplevel_in(tmp.path(), &HookWriteScope::default())
            .expect("read_toplevel")
            .values;
        assert!(
            result.is_empty(),
            "expected empty outside repo, got {:?}",
            result
        );
    }

    #[test]
    fn git_read_toplevel_parent_returns_parent_of_repo_root() {
        use std::process::Command;
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).expect("mkdir repo");
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&repo)
            .status()
            .expect("git init");

        let result = git::read_toplevel_parent_in(&repo, &HookWriteScope::default())
            .expect("read_toplevel_parent")
            .values;
        assert_eq!(result.len(), 1, "expected one entry, got {:?}", result);
        assert_eq!(
            std::path::Path::new(&result[0])
                .canonicalize()
                .expect("canonicalize"),
            tmp.path().canonicalize().expect("canonicalize tmp"),
        );
    }

    #[test]
    fn git_read_toplevel_parent_returns_empty_outside_git_repo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let result = git::read_toplevel_parent_in(tmp.path(), &HookWriteScope::default())
            .expect("read_toplevel_parent")
            .values;
        assert!(
            result.is_empty(),
            "expected empty outside repo, got {:?}",
            result
        );
    }

    // ---- UNIXP-02: agent-writable origin gate -------------------------------

    /// Create empty files named `names` in a fresh tempdir and return their
    /// display paths (the form git prints after `file:`).
    fn origins(names: &[&str]) -> (tempfile::TempDir, Vec<String>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = names
            .iter()
            .map(|n| {
                let p = dir.path().join(n);
                std::fs::write(&p, "").expect("write origin");
                p.display().to_string()
            })
            .collect();
        (dir, paths)
    }

    /// A scope whose only root is an unrelated tempdir (nothing is writable).
    fn unrelated_scope() -> (tempfile::TempDir, HookWriteScope) {
        let dir = tempfile::tempdir().expect("tempdir");
        let scope = HookWriteScope::from_roots(&[dir.path()]);
        (dir, scope)
    }

    fn sorted_roots(scope: &HookWriteScope) -> Vec<PathBuf> {
        let mut roots = scope.roots().to_vec();
        roots.sort();
        roots
    }

    fn writable_origin_stdout(origin: &str) -> String {
        format!(
            "global\tfile:{origin}\tcore.hooksPath=/h/hooks\n\
             global\tfile:{origin}\tcore.excludesFile=/h/excludes\n"
        )
    }

    #[test]
    fn drops_values_from_agent_writable_origin() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = dir.path().join(".gitconfig");
        std::fs::write(&cfg, "").expect("write cfg");
        let origin = cfg.display().to_string();
        let scope = HookWriteScope::from_roots(&[dir.path()]);

        let (out, dropped) = git::parse_lines_with_drops(&writable_origin_stdout(&origin), &scope);

        assert!(out.dirs.is_empty(), "hooksPath kept: {:?}", out.dirs);
        assert!(
            !out.files.iter().any(|p| p == "/h/excludes"),
            "excludesFile kept: {:?}",
            out.files
        );
        assert!(
            out.files.contains(&origin),
            "origin file must still be recorded: {:?}",
            out.files
        );
        assert_eq!(dropped.len(), 2, "got {dropped:?}");
        let hooks = dropped
            .iter()
            .find(|d| d.value == "/h/hooks")
            .expect("hooks drop");
        assert_eq!(hooks.token, "git:hooks-path");
        assert_eq!(hooks.origin, origin);
        assert!(!hooks.reason.is_empty());
        let excludes = dropped
            .iter()
            .find(|d| d.value == "/h/excludes")
            .expect("excludes drop");
        assert_eq!(excludes.token, "git:config-files");
        assert_eq!(excludes.origin, origin);
    }

    #[test]
    fn keeps_values_from_non_writable_origin() {
        let (_dir, o) = origins(&[".gitconfig"]);
        let (_scope_dir, scope) = unrelated_scope();

        let (out, dropped) = git::parse_lines_with_drops(&writable_origin_stdout(&o[0]), &scope);

        assert_eq!(out.dirs, vec!["/h/hooks".to_string()]);
        assert!(out.files.contains(&"/h/excludes".to_string()));
        assert!(dropped.is_empty(), "got {dropped:?}");
    }

    #[test]
    fn writable_origin_does_not_follow_include_targets() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = dir.path().join(".gitconfig");
        std::fs::write(&cfg, "").expect("write cfg");
        let origin = cfg.display().to_string();
        let scope = HookWriteScope::from_roots(&[dir.path()]);
        let stdout = format!("global\tfile:{origin}\tinclude.path=/h/included\n");

        let (out, dropped) = git::parse_lines_with_drops(&stdout, &scope);

        assert!(
            !out.files.iter().any(|p| p == "/h/included"),
            "include target from a writable origin followed: {:?}",
            out.files
        );
        assert_eq!(dropped.len(), 1, "got {dropped:?}");
    }

    #[test]
    fn unresolvable_origin_is_dropped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist").display().to_string();
        let (_scope_dir, scope) = unrelated_scope();

        let (out, dropped) = git::parse_lines_with_drops(&writable_origin_stdout(&missing), &scope);
        assert!(out.dirs.is_empty(), "missing origin kept hooksPath");
        assert_eq!(dropped.len(), 2, "missing origin: {dropped:?}");

        let (out, dropped) =
            git::parse_lines_with_drops(&writable_origin_stdout("rel/.gitconfig"), &scope);
        assert!(out.dirs.is_empty(), "relative origin kept hooksPath");
        assert_eq!(dropped.len(), 2, "relative origin: {dropped:?}");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_origin_hop_is_writable() {
        let writable = tempfile::tempdir().expect("tempdir");
        let elsewhere = tempfile::tempdir().expect("tempdir");
        let real = writable.path().join("real-gitconfig");
        std::fs::write(&real, "").expect("write real");
        let link = elsewhere.path().join(".gitconfig");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let scope = HookWriteScope::from_roots(&[writable.path()]);

        let (out, dropped) = git::parse_lines_with_drops(
            &writable_origin_stdout(&link.display().to_string()),
            &scope,
        );

        assert!(out.dirs.is_empty(), "symlinked writable origin kept values");
        assert_eq!(dropped.len(), 2, "got {dropped:?}");
    }

    /// The opposite direction: the config file is a symlink that lives INSIDE
    /// the agent-writable root and points OUTSIDE it. The agent can repoint the
    /// link, so the origin is writable even though its final target is not
    /// (perturbation gap: a canonicalize-first check only sees the target).
    #[cfg(unix)]
    #[test]
    fn symlink_inside_writable_root_pointing_outside_is_writable() {
        let writable = tempfile::tempdir().expect("tempdir");
        let elsewhere = tempfile::tempdir().expect("tempdir");
        let real = elsewhere.path().join("real-gitconfig");
        std::fs::write(&real, "").expect("write real");
        let link = writable.path().join(".gitconfig");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let scope = HookWriteScope::from_roots(&[writable.path()]);

        let (out, dropped) = git::parse_lines_with_drops(
            &writable_origin_stdout(&link.display().to_string()),
            &scope,
        );

        assert!(
            out.dirs.is_empty(),
            "a link inside the writable root kept values"
        );
        assert_eq!(dropped.len(), 2, "got {dropped:?}");
    }

    #[test]
    fn token_derived_write_grant_hides_origin() {
        let parent = tempfile::tempdir().expect("tempdir");
        let work = parent.path().join("work");
        std::fs::create_dir(&work).expect("mkdir work");
        let cfg = parent.path().join(".gitconfig");
        std::fs::write(&cfg, "").expect("write cfg");
        let stdout = writable_origin_stdout(&cfg.display().to_string());

        // Control: with only the workdir as a root the parent's config is not
        // writable, so the value is kept.
        let seed = HookWriteScope::from_roots(&[work.as_path()]);
        let (out, _) = git::parse_lines_with_drops(&stdout, &seed);
        assert_eq!(out.dirs, vec!["/h/hooks".to_string()], "control");

        // `@git:toplevel-parent` in a write list makes the parent writable.
        let tokens = vec!["@git:toplevel-parent".to_string()];
        let parent_str = parent.path().display().to_string();
        let scope = resolve_write_scope_with(seed, &work, &[tokens.as_slice()], |_, _| {
            Ok(vec![parent_str.clone()])
        })
        .expect("scope");
        let (out, dropped) = git::parse_lines_with_drops(&stdout, &scope);
        assert!(out.dirs.is_empty(), "token-derived root not honoured");
        assert_eq!(dropped.len(), 2, "got {dropped:?}");
    }

    #[test]
    fn snapshot_is_order_independent() {
        let base = tempfile::tempdir().expect("tempdir");
        let work = base.path().join("work");
        std::fs::create_dir(&work).expect("mkdir work");
        let mut dirs = Vec::new();
        for name in ["a", "b", "c"] {
            let d = base.path().join(name);
            std::fs::create_dir(&d).expect("mkdir");
            dirs.push(d);
        }
        let list_a = vec!["@git:a".to_string()];
        let list_b = vec!["@git:b".to_string()];
        let list_c = vec!["@git:c".to_string(), "/literal/ignored".to_string()];
        let lists = [list_a, list_b, list_c];
        let expand = |entries: &[String], _: &HookWriteScope| -> Result<Vec<String>> {
            Ok(entries
                .iter()
                .filter_map(|e| parse_token(e))
                .filter_map(|(_, q)| match q {
                    "a" => Some(dirs[0].display().to_string()),
                    "b" => Some(dirs[1].display().to_string()),
                    "c" => Some(dirs[2].display().to_string()),
                    _ => None,
                })
                .collect())
        };

        let orders: [[usize; 3]; 6] = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        let mut reference: Option<Vec<PathBuf>> = None;
        for order in orders {
            let ordered: Vec<&[String]> = order.iter().map(|i| lists[*i].as_slice()).collect();
            let seed = HookWriteScope::from_roots(&[work.as_path()]);
            let scope = resolve_write_scope_with(seed, &work, &ordered, expand).expect("scope");
            let roots = sorted_roots(&scope);
            for d in &dirs {
                let canonical = d.canonicalize().expect("canonicalize");
                assert!(
                    roots.contains(&canonical),
                    "{canonical:?} missing: {roots:?}"
                );
            }
            match &reference {
                None => reference = Some(roots),
                Some(r) => assert_eq!(&roots, r, "order {order:?} changed the root set"),
            }
        }
    }

    #[test]
    fn fixed_point_follows_chain_and_stops() {
        let base = tempfile::tempdir().expect("tempdir");
        let work = base.path().join("work");
        std::fs::create_dir(&work).expect("mkdir work");
        let x = base.path().join("x");
        let y = base.path().join("y");
        std::fs::create_dir(&x).expect("mkdir x");
        std::fs::create_dir(&y).expect("mkdir y");
        let x_canon = x.canonicalize().expect("canon");
        let y_canon = y.canonicalize().expect("canon");
        let tokens = vec!["@git:chain".to_string()];
        let seed = HookWriteScope::from_roots(&[work.as_path()]);
        let scope = resolve_write_scope_with(seed, &work, &[tokens.as_slice()], |_, scope| {
            // Once x is writable the "provider" additionally yields y.
            if scope.roots().contains(&x_canon) {
                Ok(vec![x.display().to_string(), y.display().to_string()])
            } else {
                Ok(vec![x.display().to_string()])
            }
        })
        .expect("converges");
        assert!(scope.roots().contains(&x_canon));
        assert!(scope.roots().contains(&y_canon));
    }

    #[test]
    fn fixed_point_cap_fails_closed() {
        let base = tempfile::tempdir().expect("tempdir");
        let work = base.path().join("work");
        std::fs::create_dir(&work).expect("mkdir work");
        let tokens = vec!["@git:grow".to_string()];
        let seed = HookWriteScope::from_roots(&[work.as_path()]);
        let mut calls = 0usize;
        let err = resolve_write_scope_with(seed, &work, &[tokens.as_slice()], |_, _| {
            calls += 1;
            Ok(vec![base
                .path()
                .join(format!("r{calls}"))
                .display()
                .to_string()])
        })
        .expect_err("a chain that never settles must fail closed");
        assert_eq!(calls, MAX_SCOPE_PASSES, "must stop at the cap");
        assert!(
            format!("{err}").contains(&MAX_SCOPE_PASSES.to_string()),
            "error must name the cap: {err}"
        );
    }

    /// Run `f` with git pointed at `global` as its only config file.
    fn with_git_global<T>(global: &Path, f: impl FnOnce() -> T) -> T {
        let _lock = crate::test_env::lock_env();
        let _guard = test_seam::GitGlobalGuard::set(global);
        f()
    }

    fn global_config_with_hooks_path(dir: &Path) -> PathBuf {
        let cfg = dir.join("gitconfig");
        std::fs::write(&cfg, "[core]\n\thooksPath = /h/hooks\n").expect("write gitconfig");
        cfg
    }

    #[test]
    fn grant_list_omits_value_and_warns() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = global_config_with_hooks_path(dir.path());
        let scope = HookWriteScope::from_roots(&[dir.path()]);
        let entries = vec!["@git:hooks-path".to_string()];

        let out = with_git_global(&cfg, || {
            expand_dynamic_tokens(&entries, Some(dir.path()), &scope, TokenListKind::Grant)
        })
        .expect("expand");

        assert!(out.is_empty(), "grant list kept a dropped value: {out:?}");
        let msg = drop_warning(&DroppedValue {
            token: "git:hooks-path".into(),
            value: "/h/hooks".into(),
            origin: "/o/.gitconfig".into(),
            reason: "writable".into(),
        });
        for needle in ["git:hooks-path", "/h/hooks", "/o/.gitconfig", "writable"] {
            assert!(msg.contains(needle), "warning lacks {needle}: {msg}");
        }
    }

    #[test]
    fn deny_list_keeps_value_and_warns() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = global_config_with_hooks_path(dir.path());
        let scope = HookWriteScope::from_roots(&[dir.path()]);
        let entries = vec!["@git:hooks-path".to_string()];

        let out = with_git_global(&cfg, || {
            expand_dynamic_tokens(&entries, Some(dir.path()), &scope, TokenListKind::Deny)
        })
        .expect("expand");

        assert_eq!(out, vec!["/h/hooks".to_string()], "deny list lost a deny");
    }

    #[test]
    fn write_scope_agrees_with_hook_integrity() {
        use crate::hook_integrity::PinRequirement;

        let root = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("tempdir");
        let inside_file = root.path().join("inside");
        let outside_file = outside.path().join("outside");
        std::fs::write(&inside_file, "").expect("write");
        std::fs::write(&outside_file, "").expect("write");
        #[allow(unused_mut)]
        let mut paths = vec![
            inside_file,
            outside_file,
            root.path().join("missing"),
            PathBuf::from("relative/.gitconfig"),
        ];
        #[cfg(unix)]
        {
            let link = outside.path().join("link");
            std::os::unix::fs::symlink(root.path().join("inside"), &link).expect("symlink");
            paths.push(link);
        }
        let scope = HookWriteScope::from_roots(&[root.path()]);
        for p in &paths {
            let expected = scope.pin_requirement(p) != PinRequirement::NotRequired;
            assert_eq!(
                origin_is_agent_writable(&scope, p).is_some(),
                expected,
                "disagreement for {}",
                p.display()
            );
        }
    }

    #[test]
    fn write_scope_check_has_a_single_predicate_in_production_text() {
        let src = include_str!("dynamic_tokens.rs");
        let production = src
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .expect("production text");
        assert_eq!(
            production.matches("pin_requirement(").count(),
            1,
            "exactly one pin_requirement call expected in production text"
        );
        for line in production.lines() {
            assert!(
                !(line.contains("starts_with(") && line.to_lowercase().contains("origin")),
                "string/path prefix test on an origin path: {line}"
            );
        }
    }

    // ---- UNIXP-02 / GHSA-7cwr: git spawn hardening + redirect check ---------

    /// A directory under `root` holding an executable file named `git`
    /// (`git.exe` on Windows). The file is a stub: it is only ever resolved,
    /// never run.
    fn fake_git_dir(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).expect("mkdir fake git dir");
        let exe = dir.join(if cfg!(windows) { "git.exe" } else { "git" });
        std::fs::write(&exe, b"stub").expect("write fake git");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake git");
        }
        dir
    }

    fn join_path_var(entries: &[&std::ffi::OsStr]) -> std::ffi::OsString {
        std::env::join_paths(entries.iter().copied()).expect("join_paths")
    }

    #[test]
    fn git_spawn_resolves_absolute_binary() {
        let root = tempfile::tempdir().expect("tempdir");
        let good = fake_git_dir(root.path(), "good");
        let path_var = join_path_var(&[
            std::ffi::OsStr::new(""),
            std::ffi::OsStr::new("."),
            std::ffi::OsStr::new("relative/dir"),
            good.as_os_str(),
        ]);
        let (_keep, scope) = unrelated_scope();

        let resolved = git::resolve_git_binary(&path_var, &scope).expect("resolve git");

        assert!(resolved.is_absolute(), "not absolute: {resolved:?}");
        assert_eq!(resolved.parent(), Some(good.as_path()));
    }

    #[test]
    fn git_spawn_ignores_relative_path_entries() {
        let path_var = join_path_var(&[
            std::ffi::OsStr::new(""),
            std::ffi::OsStr::new("."),
            std::ffi::OsStr::new("bin"),
        ]);
        let (_keep, scope) = unrelated_scope();

        let res = git::resolve_git_binary(&path_var, &scope);

        assert!(res.is_err(), "relative-only PATH must fail closed: {res:?}");
    }

    /// A relative PATH entry that really does reach a `git` binary (through
    /// the process cwd) must still be refused. The earlier relative test used
    /// directories that contain no `git`, so it failed closed even when the
    /// absolute-entry filter was removed (perturbation gap).
    #[test]
    fn git_spawn_refuses_relative_entry_that_reaches_a_git_binary() {
        let root = tempfile::tempdir().expect("tempdir");
        let evil = fake_git_dir(root.path(), "relgit");
        let cwd = std::env::current_dir().expect("cwd");
        if cwd.components().next() != evil.components().next() {
            return; // different drive/prefix: no relative route exists
        }
        let mut rel = PathBuf::new();
        for c in cwd.components() {
            if matches!(c, std::path::Component::Normal(_)) {
                rel.push("..");
            }
        }
        for c in evil.components() {
            if let std::path::Component::Normal(n) = c {
                rel.push(n);
            }
        }
        assert!(rel.is_relative(), "{rel:?}");
        let reached = cwd.join(&rel).canonicalize().ok();
        if reached != evil.canonicalize().ok() {
            return; // route does not resolve to the fixture; nothing to assert
        }
        let path_var = join_path_var(&[std::ffi::OsStr::new("."), rel.as_os_str()]);
        let (_keep, scope) = unrelated_scope();

        let res = git::resolve_git_binary(&path_var, &scope);

        assert!(
            res.is_err(),
            "a relative entry reaching a git binary must not be used: {res:?}"
        );
    }

    #[test]
    fn git_spawn_skips_agent_writable_path_dir() {
        let writable = tempfile::tempdir().expect("tempdir");
        let safe = tempfile::tempdir().expect("tempdir");
        let evil = fake_git_dir(writable.path(), "bin");
        let good = fake_git_dir(safe.path(), "bin");
        let scope = HookWriteScope::from_roots(&[writable.path()]);

        let both = join_path_var(&[evil.as_os_str(), good.as_os_str()]);
        let resolved = git::resolve_git_binary(&both, &scope).expect("safe entry wins");
        assert_eq!(resolved.parent(), Some(good.as_path()));

        let only_evil = join_path_var(&[evil.as_os_str()]);
        let res = git::resolve_git_binary(&only_evil, &scope);
        assert!(res.is_err(), "writable-only PATH must fail closed: {res:?}");
    }

    #[test]
    fn git_spawn_scrubs_git_environment() {
        const VARS: [&str; 7] = [
            "GIT_DIR",
            "GIT_COMMON_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_EXEC_PATH",
        ];
        let _lock = crate::test_env::lock_env();
        let pairs: Vec<(&'static str, &str)> = VARS.iter().map(|v| (*v, "/planted")).collect();
        let _guard = crate::test_env::EnvVarGuard::set_all(&pairs);

        let mut cmd = git::git_command(None, &HookWriteScope::default()).expect("git_command");
        cmd.env("GIT_CONFIG_GLOBAL", "/seam/config");

        let envs: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        for var in VARS {
            let entry = envs.iter().find(|(k, _)| k == var);
            assert_eq!(
                entry.map(|(_, v)| v.clone()),
                Some(None),
                "{var} must be removed from the spawned git's environment"
            );
        }
        assert_eq!(
            envs.iter()
                .find(|(k, _)| k == "GIT_CONFIG_GLOBAL")
                .and_then(|(_, v)| v.clone())
                .as_deref(),
            Some("/seam/config"),
            "a seam .env() applied after the scrub must survive"
        );
    }

    /// The blanket `GIT_` prefix scrub must remove variables that are NOT in
    /// the explicit `SCRUBBED_GIT_VARS` list (perturbation gap: removing only
    /// the prefix loop used to leave every other test green).
    #[test]
    fn git_spawn_scrubs_unlisted_git_variables() {
        const VARS: [&str; 3] = ["GIT_SSH_COMMAND", "GIT_ASKPASS", "GIT_NAMESPACE"];
        let _lock = crate::test_env::lock_env();
        let pairs: Vec<(&'static str, &str)> = VARS.iter().map(|v| (*v, "/planted")).collect();
        let _guard = crate::test_env::EnvVarGuard::set_all(&pairs);

        let cmd = git::git_command(None, &HookWriteScope::default()).expect("git_command");
        let envs: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        for var in VARS {
            let entry = envs.iter().find(|(k, _)| k == var);
            assert_eq!(
                entry.map(|(_, v)| v.clone()),
                Some(None),
                "{var} (not in the explicit list) must be removed by the GIT_ prefix scrub"
            );
        }
    }

    #[test]
    fn git_spawn_has_single_construction_site() {
        let src = include_str!("dynamic_tokens.rs");
        let production = src
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .expect("production text");
        assert_eq!(
            production.matches("Command::new(").count(),
            1,
            "exactly one git command construction site expected in production text"
        );
        let fn_at = production
            .find("fn git_command(")
            .expect("git_command constructor");
        let new_at = production.find("Command::new(").expect("construction site");
        assert!(
            new_at > fn_at,
            "the construction site must follow git_command"
        );
        assert!(
            !production[fn_at..new_at].contains("\n    fn "),
            "the construction site must be inside git_command"
        );
    }

    /// `<root>/<name>` as an initialised-looking repo: a `.git` directory.
    fn fake_repo(root: &Path, name: &str) -> PathBuf {
        let repo = root.join(name);
        std::fs::create_dir_all(repo.join(".git")).expect("mkdir repo/.git");
        repo
    }

    #[test]
    fn post_resolution_check_accepts_regular_repo() {
        let root = tempfile::tempdir().expect("tempdir");
        let repo = fake_repo(root.path(), "repo");
        let sub = repo.join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir sub");

        git::validate_git_redirect(&repo, &repo, &repo.join(".git")).expect("workdir == toplevel");
        git::validate_git_redirect(&sub, &repo, &repo.join(".git"))
            .expect("workdir below toplevel");
    }

    #[test]
    fn post_resolution_check_rejects_gitdir_pointer_outside_workdir() {
        let root = tempfile::tempdir().expect("tempdir");
        let work = root.path().join("work");
        std::fs::create_dir_all(&work).expect("mkdir work");
        let other = fake_repo(root.path(), "other");
        std::fs::write(
            work.join(".git"),
            format!("gitdir: {}\n", other.join(".git").display()),
        )
        .expect("plant .git pointer");

        let res = git::validate_git_redirect(&work, &work, &other.join(".git"));

        assert!(res.is_err(), "a pointer to another repo must be rejected");
    }

    #[test]
    fn post_resolution_check_rejects_toplevel_outside_workdir_ancestry() {
        let root = tempfile::tempdir().expect("tempdir");
        let work = root.path().join("a").join("work");
        std::fs::create_dir_all(&work).expect("mkdir work");
        let elsewhere = fake_repo(root.path(), "b");

        let res = git::validate_git_redirect(&work, &elsewhere, &elsewhere.join(".git"));

        assert!(
            res.is_err(),
            "a toplevel that is not an ancestor must be rejected"
        );
    }

    /// Build `<main>/.git/worktrees/wt/gitdir` and a linked worktree
    /// directory `<wt>` whose `.git` is a pointer file. The backlink names
    /// `<wt>/.git` when `backlink_to_wt`, else an unrelated decoy.
    fn linked_worktree(root: &Path, backlink_to_wt: bool) -> (PathBuf, PathBuf) {
        let main = fake_repo(root, "main");
        let wt = root.join("wt");
        std::fs::create_dir_all(&wt).expect("mkdir wt");
        let entry = main.join(".git").join("worktrees").join("wt");
        std::fs::create_dir_all(&entry).expect("mkdir worktrees entry");
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", entry.display()))
            .expect("write wt/.git");
        let backlink = if backlink_to_wt {
            wt.join(".git")
        } else {
            let decoy = root.join("decoy");
            std::fs::create_dir_all(&decoy).expect("mkdir decoy");
            std::fs::write(decoy.join(".git"), "gitdir: x\n").expect("write decoy .git");
            decoy.join(".git")
        };
        std::fs::write(entry.join("gitdir"), format!("{}\n", backlink.display()))
            .expect("write backlink");
        (main, wt)
    }

    #[test]
    fn post_resolution_check_accepts_linked_worktree_with_backlink() {
        let root = tempfile::tempdir().expect("tempdir");
        let (main, wt) = linked_worktree(root.path(), true);

        git::validate_git_redirect(&wt, &wt, &main.join(".git"))
            .expect("a linked worktree with a real backlink is legitimate");
    }

    #[test]
    fn post_resolution_check_rejects_forged_worktrees_entry_without_backlink() {
        let root = tempfile::tempdir().expect("tempdir");
        let (main, wt) = linked_worktree(root.path(), false);

        let res = git::validate_git_redirect(&wt, &wt, &main.join(".git"));

        assert!(
            res.is_err(),
            "a worktrees/* entry without a backlink must not count"
        );
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(["-c", "user.email=t@t.com", "-c", "user.name=T"])
            .args(args)
            .current_dir(dir)
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed");
    }

    #[test]
    fn real_git_planted_gitdir_pointer_is_dropped() {
        let root = tempfile::tempdir().expect("tempdir");
        let other = root.path().join("other");
        std::fs::create_dir_all(&other).expect("mkdir other");
        git_ok(&other, &["init", "--quiet"]);
        let work = root.path().join("work");
        std::fs::create_dir_all(&work).expect("mkdir work");
        std::fs::write(
            work.join(".git"),
            format!("gitdir: {}\n", other.join(".git").display()),
        )
        .expect("plant .git pointer");
        let scope = HookWriteScope::default();

        let common = git::read_common_dir_in(&work, &scope).expect("common-dir");
        assert!(
            common.values.is_empty(),
            "planted pointer reached the grant: {:?}",
            common.values
        );
        assert_eq!(common.dropped.len(), 1, "drop must be reported");
        assert_eq!(common.dropped[0].token, "git:common-dir");

        let main_wt = git::read_main_worktree_in(&work, &scope).expect("worktree");
        assert!(
            main_wt.values.is_empty(),
            "planted pointer reached @git:worktree: {:?}",
            main_wt.values
        );
        assert_eq!(main_wt.dropped.len(), 1);
        assert_eq!(main_wt.dropped[0].token, "git:worktree");
    }

    #[test]
    fn real_git_linked_worktree_is_kept() {
        let root = tempfile::tempdir().expect("tempdir");
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir repo");
        git_ok(&repo, &["init", "--quiet"]);
        git_ok(&repo, &["commit", "--allow-empty", "-m", "init"]);
        let wt = root.path().join("worktree");
        git_ok(&repo, &["worktree", "add", wt.to_str().expect("utf8")]);
        let scope = HookWriteScope::default();

        let common = git::read_common_dir_in(&wt, &scope).expect("common-dir");
        assert_eq!(
            common.values.len(),
            1,
            "legitimate worktree dropped: {common:?}"
        );
        assert!(
            common.dropped.is_empty(),
            "unexpected drop: {:?}",
            common.dropped
        );

        let main_wt = git::read_main_worktree_in(&wt, &scope).expect("worktree");
        assert_eq!(
            main_wt.values.len(),
            1,
            "legitimate worktree dropped: {main_wt:?}"
        );
        assert!(main_wt.dropped.is_empty());
    }

    // ---- Review-fix regressions (CR-01 / WR-01 / WR-03) ----

    #[test]
    fn z_parser_keeps_multiline_value_as_one_entry() {
        let (_dir, o) = origins(&[".gitconfig"]);
        let (_scope_dir, scope) = unrelated_scope();
        let forged = format!("a\nglobal\tfile:{}\tcore.hookspath=/evil/hooks", o[0]);
        let stdout = format!("global\0file:{0}\0core.excludesfile\n{forged}\0", o[0]);

        let (out, dropped) = git::parse_paths_with_drops(&stdout, &scope);

        assert!(dropped.is_empty(), "unexpected drop: {dropped:?}");
        assert!(out.dirs.is_empty(), "forged line became a grant: {out:?}");
        let values: Vec<&String> = out.files.iter().filter(|f| **f != o[0]).collect();
        assert_eq!(values, vec![&forged], "value must stay one whole entry");
    }

    #[test]
    fn z_parser_fails_closed_on_malformed_streams() {
        let (_dir, o) = origins(&[".gitconfig"]);
        let (_scope_dir, scope) = unrelated_scope();
        let good = format!("global\0file:{0}\0core.hookspath\n/h/hooks\0", o[0]);
        let cases = [
            // unterminated final record
            format!("{good}global\0file:{0}\0core.hookspath\n/evil", o[0]),
            // partial triple
            format!("{good}global\0file:{0}\0", o[0]),
            // unknown scope token
            format!("{good}bogus\0file:{0}\0core.hookspath\n/evil\0", o[0]),
            // empty key
            format!("{good}global\0file:{0}\0\n/evil\0", o[0]),
        ];
        for stdout in &cases {
            let (out, _) = git::parse_paths_with_drops(stdout, &scope);
            assert_eq!(out.dirs, vec!["/h/hooks".to_string()], "case {stdout:?}");
            assert!(
                !out.files.iter().any(|f| f.contains("evil"))
                    && !out.dirs.iter().any(|d| d.contains("evil")),
                "malformed tail produced a grant: {out:?}"
            );
        }
    }

    #[test]
    fn z_parser_valueless_key_and_empty_value_yield_no_grant() {
        let (_dir, o) = origins(&[".gitconfig"]);
        let (_scope_dir, scope) = unrelated_scope();
        let stdout = format!(
            "global\0file:{0}\0core.hookspath\0global\0file:{0}\0core.excludesfile\n\0",
            o[0]
        );
        let (out, dropped) = git::parse_paths_with_drops(&stdout, &scope);
        assert!(
            out.dirs.is_empty() && dropped.is_empty(),
            "{out:?} {dropped:?}"
        );
        assert_eq!(out.files, vec![o[0].clone()]);
    }

    #[test]
    fn real_git_forged_scope_line_in_value_yields_no_grant() {
        let trusted = tempfile::tempdir().expect("trusted dir");
        let global = trusted.path().join("gitconfig");
        std::fs::write(&global, "[core]\n\thooksPath = /h/hooks\n").expect("write global");
        let work = tempfile::tempdir().expect("work dir");
        let repo = work.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir repo");
        git_ok(&repo, &["init", "--quiet"]);
        // A value in the agent-writable repo config that imitates a trusted
        // `global` entry from the trusted global config file.
        let forged = format!(
            "x\nglobal\tfile:{}\tcore.hookspath=/evil/hooks",
            global.display()
        );
        git_ok(&repo, &["config", "core.foo", &forged]);
        let scope = HookWriteScope::from_roots(&[work.path()]);

        let (hooks, files) = with_git_global(&global, || {
            (
                git::read_hooks_path(Some(&repo), &scope).expect("hooks-path"),
                git::read_files(Some(&repo), &scope).expect("config-files"),
            )
        });

        // Positive control: the genuine global entry is still granted.
        assert_eq!(hooks.values, vec!["/h/hooks".to_string()], "{hooks:?}");
        for v in hooks.values.iter().chain(files.values.iter()) {
            assert!(!v.contains("evil"), "forged value became a grant: {v}");
        }
    }

    #[test]
    fn real_git_non_ascii_origin_path_is_resolved() {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("h\u{e9}llo-\u{fc}ser");
        if std::fs::create_dir_all(&dir).is_err() {
            return; // host filesystem cannot hold a non-ASCII name
        }
        let global = dir.join("gitconfig");
        std::fs::write(&global, "[core]\n\thooksPath = /h/hooks\n").expect("write global");
        let other = tempfile::tempdir().expect("other");
        let scope = HookWriteScope::from_roots(&[other.path()]);

        let out = with_git_global(&global, || git::read_hooks_path(Some(other.path()), &scope))
            .expect("hooks-path");

        assert_eq!(out.values, vec!["/h/hooks".to_string()], "{out:?}");
        assert!(out.dropped.is_empty(), "{:?}", out.dropped);
        let files = with_git_global(&global, || git::read_files(Some(other.path()), &scope))
            .expect("config-files");
        assert!(
            files.values.iter().any(|f| Path::new(f) == global),
            "non-ASCII origin not recorded verbatim: {:?}",
            files.values
        );
    }

    #[test]
    fn real_git_core_worktree_redirect_of_toplevel_is_dropped() {
        let root = tempfile::tempdir().expect("tempdir");
        let work = root.path().join("work");
        let victim = root.path().join("victim");
        std::fs::create_dir_all(&work).expect("mkdir work");
        std::fs::create_dir_all(&victim).expect("mkdir victim");
        git_ok(&work, &["init", "--quiet"]);
        git_ok(
            &work,
            &["config", "core.worktree", victim.to_str().expect("utf8")],
        );
        let scope = HookWriteScope::default();

        let out = git::read_toplevel_in(&work, &scope).expect("toplevel");

        assert!(
            !out.values.iter().any(|v| Path::new(v) == victim),
            "core.worktree redirect reached @git:toplevel: {:?}",
            out.values
        );
        assert_eq!(out.dropped.len(), 1, "drop must be reported: {out:?}");
        assert_eq!(out.dropped[0].token, "git:toplevel");
    }
}
