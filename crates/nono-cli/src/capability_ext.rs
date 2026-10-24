//! CLI-specific extensions for CapabilitySet
//!
//! This module provides methods to construct a CapabilitySet from CLI arguments
//! or profiles. These are CLI-specific and not part of the core library.

use crate::cli::SandboxArgs;
use crate::policy;
use crate::profile::{expand_vars, Profile, BUILTIN_TEMPLATE_VARS};
use crate::protected_paths::{self, ProtectedRoots};
use nono::{
    AccessMode, CapabilitySet, CapabilitySource, FsCapability, NonoError, Result, SocketScope,
    UnixSocketCapability, UnixSocketMode,
};
use std::path::{Path, PathBuf};
use tracing::{debug, info, warn};

// PROF-02b (Phase 110 Plan 02, D-01/D-02): `@git:*` dynamic-token expansion is
// only meaningful on platforms where the fork-owned `dynamic_tokens` module's
// git-config introspection runs; on non-Unix targets there is no dynamic-token
// feature at all, so entries pass through unchanged (matches upstream's own
// documented non-Unix behavior for this cfg split).
use crate::dynamic_tokens::TokenListKind;
use crate::hook_integrity::HookWriteScope;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::dynamic_tokens::expand_dynamic_tokens;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn expand_dynamic_tokens(
    entries: &[String],
    _workdir: Option<&Path>,
    _scope: &HookWriteScope,
    _kind: TokenListKind,
) -> Result<Vec<String>> {
    Ok(entries.to_vec())
}

/// Snapshot the roots the sandboxed agent can write, for judging whether a
/// value read from a git config file can be trusted (UNIXP-02, D-19).
///
/// Covers every source of write access that exists by the time the dynamic
/// tokens are expanded: group grants and the workdir (via `caps`), literal
/// profile write grants, the write grants the CLI flags add later in
/// [`add_cli_overrides`], the implied read-write grants of the `*-bind` unix
/// socket forms, and the outputs of tokens that sit in write-granting lists
/// (e.g. `@git:toplevel-parent`), iterated to a bounded fixed point. The
/// result is deliberately a superset: an extra root can only cause a value to
/// be withheld, never trusted.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn token_write_scope(
    profile: &Profile,
    workdir: &Path,
    args: &SandboxArgs,
    caps: &CapabilitySet,
) -> Result<HookWriteScope> {
    use crate::dynamic_tokens::{is_dynamic_token, resolve_write_scope};

    let fs = &profile.filesystem;
    let policy_adds = &profile.policy;
    let token_write_lists: [&[String]; 6] = [
        &fs.allow,
        &fs.write,
        &fs.allow_file,
        &fs.write_file,
        &policy_adds.add_allow_readwrite,
        &policy_adds.add_allow_write,
    ];

    let mut extra_write_roots: Vec<PathBuf> = Vec::new();
    // Literal (non-token) entries of the write-granting profile lists. Token
    // entries are resolved by `resolve_write_scope` itself.
    for list in token_write_lists {
        for entry in list.iter().filter(|entry| !is_dynamic_token(entry)) {
            extra_write_roots.push(expand_profile_path(
                entry,
                workdir,
                profile.agent.is_some(),
            )?);
        }
    }
    // Profile unix-socket `*-bind` forms grant read-write on the socket path
    // (and, for a not-yet-existing socket, its parent directory).
    for entry in fs
        .unix_socket_bind
        .iter()
        .chain(&fs.unix_socket_dir_bind)
        .chain(&fs.unix_socket_subtree_bind)
    {
        let path = expand_profile_path(entry, workdir, profile.agent.is_some())?;
        if let Some(parent) = path.parent() {
            extra_write_roots.push(parent.to_path_buf());
        }
        extra_write_roots.push(path);
    }
    // Write grants `add_cli_overrides` will add after the tokens are expanded.
    for path in args
        .allow
        .iter()
        .chain(&args.write)
        .chain(&args.allow_file)
        .chain(&args.write_file)
        .chain(&args.allow_unix_socket_dir_bind)
        .chain(&args.allow_unix_socket_subtree_bind)
    {
        extra_write_roots.push(path.clone());
    }
    for path in &args.allow_unix_socket_bind {
        if let Some(parent) = path.parent() {
            extra_write_roots.push(parent.to_path_buf());
        }
        extra_write_roots.push(path.clone());
    }

    resolve_write_scope(workdir, caps, &extra_write_roots, &token_write_lists)
}

/// Non-Unix twin: there is no dynamic-token feature (entries pass through
/// unchanged), so the snapshot is just what the capability set already grants.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn token_write_scope(
    _profile: &Profile,
    workdir: &Path,
    _args: &SandboxArgs,
    caps: &CapabilitySet,
) -> Result<HookWriteScope> {
    Ok(HookWriteScope::from_capabilities(workdir, caps))
}

/// Expand a profile path template.
///
/// For a profile WITHOUT an agent block, arbitrary `$VAR` tokens from the
/// process environment are resolved first, then built-in nono vars (`$HOME`,
/// `$WORKDIR`, `$TMPDIR`, `$XDG_*`, etc.) are applied via `expand_vars`.
///
/// For a profile WITH an agent block (`agent_profile`), the environment is
/// never consulted: a template that names anything outside
/// [`BUILTIN_TEMPLATE_VARS`] is refused before any lookup (the parse-time rule
/// in `profile::validate_agent_profile_self_contained` already refused it; this
/// is the second line), and a built-in-only template is expanded by
/// `expand_vars` alone. The error names no variable and no value.
///
/// Named distinctly from `crate::policy::expand_path` (different module,
/// different signature, different purpose — see Phase 110 Plan 02 Pitfall 1)
/// to avoid a same-name footgun.
fn expand_profile_path(template: &str, workdir: &Path, agent_profile: bool) -> Result<PathBuf> {
    if agent_profile {
        if is_env_sourced_template(template) {
            return Err(NonoError::ProfileParse(
                "profile path template rejected: a non-built-in environment template in an \
                 agent profile (fail-secure: not started)"
                    .to_string(),
            ));
        }
        return expand_vars(template, workdir);
    }
    let after_env = policy::expand_env_vars(template);
    expand_vars(&after_env, workdir)
}

/// True when `template` carries a token outside [`BUILTIN_TEMPLATE_VARS`]:
/// its expanded value can come from the supervisor's environment.
fn is_env_sourced_template(template: &str) -> bool {
    !policy::non_builtin_template_tokens(template, BUILTIN_TEMPLATE_VARS).is_empty()
}

/// What to print for a profile path in a log line or message: the TEMPLATE
/// when its value can come from the supervisor's environment (so the value
/// never reaches a console or a log file), otherwise the expanded path.
fn profile_path_display(template: &str, expanded: &Path) -> String {
    if is_env_sourced_template(template) {
        template.to_string()
    } else {
        expanded.display().to_string()
    }
}

/// Replace any error about an environment-sourced profile path with one that
/// names the template only. Errors from path validation and capability
/// construction embed the expanded path.
fn shield_env_template<T>(template: &str, result: Result<T>) -> Result<T> {
    match result {
        Err(_) if is_env_sourced_template(template) => Err(NonoError::ConfigParse(format!(
            "Profile path template '{template}' was rejected \
             (the expanded path is not shown because the template reads the environment)"
        ))),
        other => other,
    }
}

/// Try to create a directory capability, warning and skipping on PathNotFound.
/// Propagates all other errors.
fn try_new_dir(path: &Path, access: AccessMode, label: &str) -> Result<Option<FsCapability>> {
    try_new_dir_shown(path, access, label, &path.display().to_string())
}

/// [`try_new_dir`] with the text to print for the path (`shown`), so a path
/// that came from an environment-sourced template prints as the template.
fn try_new_dir_shown(
    path: &Path,
    access: AccessMode,
    label: &str,
    shown: &str,
) -> Result<Option<FsCapability>> {
    match FsCapability::new_dir(path, access) {
        Ok(cap) => Ok(Some(cap)),
        Err(NonoError::PathNotFound(_)) => {
            warn!("{}: {}", label, shown);
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Try to create a file capability, warning and skipping on PathNotFound.
/// Propagates all other errors.
fn try_new_file(path: &Path, access: AccessMode, label: &str) -> Result<Option<FsCapability>> {
    try_new_file_shown(path, access, label, &path.display().to_string())
}

/// [`try_new_file`] with the text to print for the path (`shown`).
fn try_new_file_shown(
    path: &Path,
    access: AccessMode,
    label: &str,
    shown: &str,
) -> Result<Option<FsCapability>> {
    match FsCapability::new_file(path, access) {
        Ok(cap) => Ok(Some(cap)),
        Err(NonoError::PathNotFound(_)) => {
            handle_missing_file_capability(path, access, label, shown)
        }
        Err(e) => Err(e),
    }
}

/// Try to create a single-file AF_UNIX socket capability.
///
/// Both modes accept non-existent paths:
/// - `Connect`: via the library's NotFound warn-and-skip path (useful
///   for profile grants that only exist in some environments).
/// - `ConnectBind`: via the library's parent-canonicalise fallback.
///   `bind(2)` creates the socket file, so granting before the file
///   exists is the normal workflow; the caller must separately widen
///   the implied filesystem grant to the parent directory in that
///   case — see [`add_cli_unix_socket_caps`].
fn try_new_unix_socket_file(
    path: &Path,
    mode: UnixSocketMode,
    label: &str,
) -> Result<Option<UnixSocketCapability>> {
    match UnixSocketCapability::new_file(path, mode) {
        Ok(cap) => Ok(Some(cap)),
        Err(NonoError::PathNotFound(_)) => {
            info!("{}: {}", label, path.display());
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Try to create a directory-backed AF_UNIX socket capability.
fn try_new_unix_socket_dir_scoped(
    path: &Path,
    mode: UnixSocketMode,
    scope: SocketScope,
    label: &str,
) -> Result<Option<UnixSocketCapability>> {
    let result = match scope {
        SocketScope::DirChildren => UnixSocketCapability::new_dir(path, mode),
        SocketScope::DirSubtree => UnixSocketCapability::new_dir_subtree(path, mode),
        SocketScope::File => {
            return Err(NonoError::SandboxInit(
                "unix socket directory grant requires a directory scope".to_string(),
            ));
        }
    };
    match result {
        Ok(cap) => Ok(Some(cap)),
        Err(NonoError::PathNotFound(_)) => {
            info!("{}: {}", label, path.display());
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Apply all `--allow-unix-socket*` flag groups to `caps`.
///
/// Each flag adds a [`UnixSocketCapability`] and auto-registers the
/// implied [`FsCapability`] (CLI-side sugar per #696). The socket-level
/// grant is non-recursive (enforced by `UnixSocketCapability::covers`);
/// the fs grant for directory forms is recursive by design — that's
/// Landlock's only expressible granularity.
fn add_cli_unix_socket_caps(
    caps: &mut CapabilitySet,
    args: &SandboxArgs,
    protected_roots: &ProtectedRoots,
    allow_parent_of_protected: bool,
) -> Result<()> {
    const LBL_SOCK_FILE: &str = "Skipping non-existent unix socket (connect grant)";
    const LBL_SOCK_FILE_BIND: &str = "Skipping non-existent unix socket (connect+bind grant)";
    const LBL_SOCK_DIR: &str = "Skipping non-existent unix socket directory (connect grant)";
    const LBL_SOCK_DIR_BIND: &str =
        "Skipping non-existent unix socket directory (connect+bind grant)";
    const LBL_FS_FILE_IMPLIED: &str = "Skipping implied fs grant for non-existent unix socket";
    const LBL_FS_DIR_IMPLIED: &str =
        "Skipping implied fs grant for non-existent unix socket directory";
    const LBL_SOCK_SUBTREE: &str = "Skipping non-existent unix socket subtree (connect grant)";
    const LBL_SOCK_SUBTREE_BIND: &str =
        "Skipping non-existent unix socket subtree (connect+bind grant)";
    const LBL_FS_DIR_IMPLIED_BIND_PARENT: &str =
        "Skipping implied fs grant on parent of pending unix socket bind path";

    for path in &args.allow_unix_socket {
        validate_requested_file(path, "CLI", protected_roots, allow_parent_of_protected)?;
        let sock_cap = try_new_unix_socket_file(path, UnixSocketMode::Connect, LBL_SOCK_FILE)?;
        if let Some(cap) = sock_cap {
            caps.add_unix_socket(cap);
            // Only register the implied fs grant when the socket grant
            // itself was accepted — otherwise we'd silently add a
            // filesystem permission on a path the user is also asking
            // to connect to, without the corresponding unix-socket
            // grant (the two must stay coupled).
            if let Some(cap) = try_new_file(path, AccessMode::Read, LBL_FS_FILE_IMPLIED)? {
                caps.add_fs(cap);
            }
        }
    }

    for path in &args.allow_unix_socket_bind {
        validate_requested_file(path, "CLI", protected_roots, allow_parent_of_protected)?;

        // Dangling symlink guard: a symlink that exists on disk but
        // whose target doesn't is NOT the normal "future socket file"
        // case — `bind(2)` would punch through the symlink to create
        // at the target, which might be a different path than the
        // operator supplied. Reject loudly; users with a legitimate
        // dangling-symlink workflow can unlink the symlink first.
        //
        // `path.symlink_metadata().is_ok()` checks the link itself,
        // `path.exists()` follows it. The combination is: link exists
        // (symlink_metadata ok) but target doesn't (exists false).
        if path.symlink_metadata().is_ok() && !path.exists() {
            return Err(NonoError::SandboxInit(format!(
                "connect+bind unix socket grant rejects dangling symlink \
                 (bind would create at the symlink's target path, which is \
                 not what operators usually intend): {}",
                path.display()
            )));
        }

        let sock_cap =
            try_new_unix_socket_file(path, UnixSocketMode::ConnectBind, LBL_SOCK_FILE_BIND)?;
        if let Some(cap) = sock_cap {
            caps.add_unix_socket(cap);
            // Implied fs grant: ReadWrite. If the path exists, grant
            // file-scoped — narrow. If it doesn't, widen to the parent
            // directory because `bind(2)` needs write on the parent to
            // create the inode. Landlock/Seatbelt can't express a
            // per-file "create at this exact path" grant; operators
            // who want tighter scope should prefer
            // `--allow-unix-socket-dir-bind` with a scoped directory.
            if path.exists() {
                if let Some(cap) = try_new_file(path, AccessMode::ReadWrite, LBL_FS_FILE_IMPLIED)? {
                    caps.add_fs(cap);
                }
            } else if let Some(parent) = path.parent() {
                if let Some(cap) = try_new_dir(
                    parent,
                    AccessMode::ReadWrite,
                    LBL_FS_DIR_IMPLIED_BIND_PARENT,
                )? {
                    caps.add_fs(cap);
                }
            }
        }
    }

    for path in &args.allow_unix_socket_dir {
        validate_requested_dir(path, "CLI", protected_roots, allow_parent_of_protected)?;
        let sock_cap = try_new_unix_socket_dir_scoped(
            path,
            UnixSocketMode::Connect,
            SocketScope::DirChildren,
            LBL_SOCK_DIR,
        )?;
        if let Some(cap) = sock_cap {
            caps.add_unix_socket(cap);
            if let Some(cap) = try_new_dir(path, AccessMode::Read, LBL_FS_DIR_IMPLIED)? {
                caps.add_fs(cap);
            }
        }
    }

    for path in &args.allow_unix_socket_dir_bind {
        validate_requested_dir(path, "CLI", protected_roots, allow_parent_of_protected)?;
        let sock_cap = try_new_unix_socket_dir_scoped(
            path,
            UnixSocketMode::ConnectBind,
            SocketScope::DirChildren,
            LBL_SOCK_DIR_BIND,
        )?;
        if let Some(cap) = sock_cap {
            caps.add_unix_socket(cap);
            if let Some(cap) = try_new_dir(path, AccessMode::ReadWrite, LBL_FS_DIR_IMPLIED)? {
                caps.add_fs(cap);
            }
        }
    }

    for path in &args.allow_unix_socket_subtree {
        validate_requested_dir(path, "CLI", protected_roots, allow_parent_of_protected)?;
        let sock_cap = try_new_unix_socket_dir_scoped(
            path,
            UnixSocketMode::Connect,
            SocketScope::DirSubtree,
            LBL_SOCK_SUBTREE,
        )?;
        if let Some(cap) = sock_cap {
            caps.add_unix_socket(cap);
            if let Some(cap) = try_new_dir(path, AccessMode::Read, LBL_FS_DIR_IMPLIED)? {
                caps.add_fs(cap);
            }
        }
    }

    for path in &args.allow_unix_socket_subtree_bind {
        validate_requested_dir(path, "CLI", protected_roots, allow_parent_of_protected)?;
        let sock_cap = try_new_unix_socket_dir_scoped(
            path,
            UnixSocketMode::ConnectBind,
            SocketScope::DirSubtree,
            LBL_SOCK_SUBTREE_BIND,
        )?;
        if let Some(cap) = sock_cap {
            caps.add_unix_socket(cap);
            if let Some(cap) = try_new_dir(path, AccessMode::ReadWrite, LBL_FS_DIR_IMPLIED)? {
                caps.add_fs(cap);
            }
        }
    }

    Ok(())
}

/// Create a profile capability for an exact path that is usually expected to be a file.
///
/// Some clients use lock directories at paths that historically held lock files
/// (for example `~/.claude.lock`). On macOS we can preserve exact-path semantics
/// for that directory by emitting a literal path rule instead of widening to a
/// recursive directory grant. On other platforms, fail closed.
fn try_new_profile_exact_path(
    path: &Path,
    access: AccessMode,
    label: &str,
    shown: &str,
    protected_roots: &ProtectedRoots,
) -> Result<Option<FsCapability>> {
    #[cfg(target_os = "macos")]
    let _ = (label, shown);

    if path.exists() && path.is_dir() {
        validate_requested_dir(path, "Profile", protected_roots, false)?;
    } else {
        validate_requested_file(path, "Profile", protected_roots, false)?;
    }

    match new_exact_path_capability(path, access) {
        Ok(cap) => Ok(Some(cap)),
        #[cfg(not(target_os = "macos"))]
        Err(NonoError::PathNotFound(_)) => {
            info!("{}: {}", label, shown);
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn new_exact_path_capability(path: &Path, access: AccessMode) -> Result<FsCapability> {
    match FsCapability::new_file(path, access) {
        Ok(cap) => Ok(cap),
        Err(NonoError::ExpectedFile(_)) => new_exact_directory_path_capability(path, access),
        Err(NonoError::PathNotFound(_)) => {
            let cap = new_future_file_capability(path, access)?;
            debug!(
                "Granting future exact file capability on macOS for missing path: {}",
                path.display()
            );
            Ok(cap)
        }
        Err(err) => Err(err),
    }
}

#[cfg(not(target_os = "macos"))]
fn new_exact_path_capability(path: &Path, access: AccessMode) -> Result<FsCapability> {
    FsCapability::new_file(path, access)
}

#[cfg(target_os = "macos")]
fn handle_missing_file_capability(
    path: &Path,
    access: AccessMode,
    _label: &str,
    shown: &str,
) -> Result<Option<FsCapability>> {
    let cap = new_future_file_capability(path, access)?;
    debug!(
        "Granting future exact file capability on macOS for missing path: {}",
        shown
    );
    Ok(Some(cap))
}

#[cfg(not(target_os = "macos"))]
fn handle_missing_file_capability(
    _path: &Path,
    _access: AccessMode,
    label: &str,
    shown: &str,
) -> Result<Option<FsCapability>> {
    warn!("{}: {}", label, shown);
    Ok(None)
}

#[cfg(target_os = "macos")]
fn new_exact_directory_path_capability(path: &Path, access: AccessMode) -> Result<FsCapability> {
    let resolved = path.canonicalize().map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            NonoError::PathNotFound(path.to_path_buf())
        } else {
            NonoError::PathCanonicalization {
                path: path.to_path_buf(),
                source,
            }
        }
    })?;

    debug!(
        "Profile exact-file path resolved as directory; granting exact macOS literal path access: {}",
        path.display()
    );

    Ok(FsCapability {
        original: path.to_path_buf(),
        resolved,
        access,
        // On macOS, `is_file = true` makes Seatbelt emit a literal path rule
        // rather than a recursive subpath rule. The target may still be a
        // directory; the important property is exact-path matching.
        is_file: true,
        source: CapabilitySource::Profile,
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn new_future_file_capability(path: &Path, access: AccessMode) -> Result<FsCapability> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_err(NonoError::Io)?.join(path)
    };

    Ok(FsCapability {
        original: path.to_path_buf(),
        resolved: resolve_missing_leaf_path(&absolute)?,
        access,
        is_file: true,
        source: CapabilitySource::User,
    })
}

#[cfg(target_os = "macos")]
fn resolve_missing_leaf_path(path: &Path) -> Result<PathBuf> {
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(mut canonical) => {
                if let Ok(relative) = path.strip_prefix(ancestor) {
                    canonical.push(relative);
                }
                return Ok(canonical);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(NonoError::PathCanonicalization {
                    path: path.to_path_buf(),
                    source: err,
                });
            }
        }
    }

    Err(NonoError::PathNotFound(path.to_path_buf()))
}

/// Add a platform rule to allow atomic-write temp files for a writable file.
///
/// Many tools (e.g. Claude Code) write atomically by creating a temp file
/// (`file.tmp.PID.TIMESTAMP`) then renaming it over the target. This function
/// adds a Seatbelt regex rule to permit creating/writing those temp files
/// alongside the allowed file.
#[cfg(target_os = "macos")]
fn add_atomic_write_rule(caps: &mut CapabilitySet, cap: &FsCapability) -> Result<()> {
    if !matches!(cap.access, AccessMode::Write | AccessMode::ReadWrite) {
        return Ok(());
    }

    fn add_rule_for_path(caps: &mut CapabilitySet, path: &Path) -> Result<()> {
        let path_str = path.to_str().ok_or_else(|| {
            NonoError::SandboxInit(format!(
                "non-UTF-8 path for atomic write rule: {}",
                path.display()
            ))
        })?;
        let rule = crate::policy::atomic_temp_write_rule(path_str)?;
        caps.add_platform_rule(&rule)
    }

    add_rule_for_path(caps, &cap.resolved)?;
    if cap.original != cap.resolved {
        add_rule_for_path(caps, &cap.original)?;
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn add_atomic_write_rule(_caps: &mut CapabilitySet, _cap: &FsCapability) -> Result<()> {
    Ok(())
}

fn apply_profile_dir_allows(
    path_templates: &[String],
    access: AccessMode,
    workdir: &Path,
    protected_roots: &ProtectedRoots,
    caps: &mut CapabilitySet,
    label_prefix: &str,
) -> Result<()> {
    for path_template in path_templates {
        let path = expand_vars(path_template, workdir)?;
        validate_requested_dir(&path, "Profile", protected_roots, false)?;
        let label = format!(
            "{label_prefix} '{}' does not exist, skipping",
            path_template
        );
        if let Some(mut cap) = try_new_dir(&path, access, &label)? {
            cap.source = CapabilitySource::Profile;
            caps.add_fs(cap);
        }
    }
    Ok(())
}

fn validate_requested_dir(
    path: &Path,
    source: &str,
    protected_roots: &ProtectedRoots,
    allow_parent_of_protected: bool,
) -> Result<()> {
    if path.exists() && !path.is_dir() {
        return Err(NonoError::ConfigParse(format!(
            "{} path '{}' is not a directory. \
             Use --allow-file for single files.",
            source,
            path.display()
        )));
    }
    if !path.exists() && source == "CLI" {
        warn!("'{}' does not exist and will be ignored.", path.display());
    }
    protected_paths::validate_requested_path_against_protected_roots(
        path,
        false,
        source,
        protected_roots.as_paths(),
        allow_parent_of_protected,
    )
}

fn validate_requested_file(
    path: &Path,
    source: &str,
    protected_roots: &ProtectedRoots,
    allow_parent_of_protected: bool,
) -> Result<()> {
    protected_paths::validate_requested_path_against_protected_roots(
        path,
        true,
        source,
        protected_roots.as_paths(),
        allow_parent_of_protected,
    )
}

pub(crate) fn default_profile_groups() -> Result<Vec<String>> {
    let profile = crate::policy::get_policy_profile("default")?
        .ok_or_else(|| NonoError::ProfileNotFound("default".to_string()))?;
    Ok(profile.security.groups)
}

#[must_use]
pub(crate) fn retains_missing_exact_file_grants() -> bool {
    cfg!(target_os = "macos")
}

/// Result of building a CapabilitySet from CLI args or a profile.
///
/// `needs_unlink_overrides` defers `policy::apply_unlink_overrides()` until the
/// caller has added every writable path (including CWD).
///
/// `deny_paths` carries the resolved policy-deny set (groups + profile
/// `add_deny_access`) so the caller can re-run `validate_deny_overlaps` after
/// it adds further allow paths (e.g. `--allow-cwd`). Without this, a deny
/// configured by the profile can silently be neutralised on Linux when a later
/// allow path covers it — which Landlock cannot enforce.
#[derive(Debug)]
pub struct PreparedCaps {
    pub caps: CapabilitySet,
    pub needs_unlink_overrides: bool,
    pub deny_paths: Vec<PathBuf>,
    /// Glob-root deny rules (WPATH-01): the literal prefix of each glob deny
    /// entry, recorded distinctly from `deny_paths` (never a literal deny).
    /// Consumed by the overlap assertion in a later plan.
    pub glob_roots: Vec<crate::deny_model::GlobDenyRoot>,
    /// User-granted paths (macOS) that a deny group silently blocks, paired
    /// with the deny group that blocks each. Surfaced as a single folded line
    /// in the capability summary; `(path, Some(group_name))`.
    pub blocked_grants: Vec<(PathBuf, Option<String>)>,
}

/// Extension trait for CapabilitySet to add CLI-specific construction methods.
pub trait CapabilitySetExt {
    /// Create a capability set from CLI sandbox arguments.
    fn from_args(args: &SandboxArgs) -> Result<PreparedCaps>;

    /// Create a capability set from a profile with CLI overrides.
    fn from_profile(profile: &Profile, workdir: &Path, args: &SandboxArgs) -> Result<PreparedCaps>;
}

impl CapabilitySetExt for CapabilitySet {
    fn from_args(args: &SandboxArgs) -> Result<PreparedCaps> {
        let mut caps = CapabilitySet::new();
        let protected_roots = ProtectedRoots::from_defaults()?;

        // Resolve base policy groups (system paths, deny rules, dangerous commands)
        let loaded_policy = policy::load_embedded_policy()?;
        let default_groups = default_profile_groups()?;
        let mut resolved = policy::resolve_groups(&loaded_policy, &default_groups, &mut caps)?;

        // Directory permissions (canonicalize handles existence check atomically)
        for path in &args.allow {
            validate_requested_dir(path, "CLI", &protected_roots, false)?;
            if let Some(cap) =
                try_new_dir(path, AccessMode::ReadWrite, "Skipping non-existent path")?
            {
                caps.add_fs(cap);
            }
        }

        for path in &args.read {
            validate_requested_dir(path, "CLI", &protected_roots, false)?;
            if let Some(cap) = try_new_dir(path, AccessMode::Read, "Skipping non-existent path")? {
                caps.add_fs(cap);
            }
        }

        for path in &args.write {
            validate_requested_dir(path, "CLI", &protected_roots, false)?;
            if let Some(cap) = try_new_dir(path, AccessMode::Write, "Skipping non-existent path")? {
                caps.add_fs(cap);
            }
        }

        // Single file permissions
        for path in &args.allow_file {
            validate_requested_file(path, "CLI", &protected_roots, false)?;
            if let Some(cap) =
                try_new_file(path, AccessMode::ReadWrite, "Skipping non-existent file")?
            {
                add_atomic_write_rule(&mut caps, &cap)?;
                caps.add_fs(cap);
            }
        }

        for path in &args.read_file {
            validate_requested_file(path, "CLI", &protected_roots, false)?;
            if let Some(cap) = try_new_file(path, AccessMode::Read, "Skipping non-existent file")? {
                caps.add_fs(cap);
            }
        }

        for path in &args.write_file {
            validate_requested_file(path, "CLI", &protected_roots, false)?;
            if let Some(cap) = try_new_file(path, AccessMode::Write, "Skipping non-existent file")?
            {
                add_atomic_write_rule(&mut caps, &cap)?;
                caps.add_fs(cap);
            }
        }

        // AF_UNIX socket caps (file, directory, and subtree forms)
        // See add_cli_unix_socket_caps for the full flag handling + implied
        // filesystem grant logic.
        add_cli_unix_socket_caps(&mut caps, args, &protected_roots, false)?;

        apply_cli_network_mode(&mut caps, args);

        // Localhost IPC ports
        for port in &args.allow_port {
            caps.add_localhost_port(*port);
        }

        // Outbound TCP connect port allowlist (Linux Landlock V4+ only)
        #[cfg(target_os = "macos")]
        if !args.allow_connect_port.is_empty() {
            return Err(NonoError::UnsupportedPlatform(
                "--allow-connect-port is not supported on macOS: Seatbelt cannot filter by TCP port. \
                 Use --allow-domain for host-level filtering, or ProxyOnly mode."
                    .to_string(),
            ));
        }
        #[cfg(not(target_os = "macos"))]
        for port in &args.allow_connect_port {
            caps.add_tcp_connect_port(*port);
        }

        // Command allow/block lists
        for cmd in &args.allow_command {
            caps.add_allowed_command(cmd.clone());
        }

        for cmd in &args.block_command {
            caps.add_blocked_command(cmd);
        }

        // --allow-gpu wiring (D-12 upstream parity port).
        //
        // On Windows the warning fires and the capability is deliberately
        // NOT added — proof that the Windows sandbox state is byte-identical
        // with and without the flag (D-21 invariant).
        args.warn_if_allow_gpu_unsupported_on_platform();
        #[cfg(not(target_os = "windows"))]
        if args.allow_gpu {
            caps.set_gpu(true);
        }

        let blocked_grants = finalize_caps(&mut caps, &mut resolved, &loaded_policy, args, &[])?;

        let glob_roots = resolved.deny.glob_roots().to_vec();
        Ok(PreparedCaps {
            caps,
            needs_unlink_overrides: resolved.needs_unlink_overrides,
            glob_roots,
            deny_paths: resolved.deny.into_paths(),
            blocked_grants,
        })
    }

    fn from_profile(profile: &Profile, workdir: &Path, args: &SandboxArgs) -> Result<PreparedCaps> {
        let mut caps = CapabilitySet::new();
        let protected_roots = ProtectedRoots::from_defaults()?;
        let allow_parent_of_protected = profile.allow_parent_of_protected.unwrap_or(false);

        // Resolve policy groups from the already-finalized profile.
        let loaded_policy = policy::load_embedded_policy()?;
        let groups = profile.security.groups.clone();
        let mut resolved = policy::resolve_groups(&loaded_policy, &groups, &mut caps)?;
        debug!("Resolved {} policy groups", resolved.names.len());

        // UNIXP-02 (D-19): snapshot the roots the agent can write ONCE, before any
        // dynamic token is expanded for real, so a git config file the agent can
        // write is recognised regardless of list order or token-derived grants.
        let token_scope = token_write_scope(profile, workdir, args, &caps)?;

        // Process profile filesystem config (profile-specific paths on top of groups).
        // These are marked as CapabilitySource::Profile so they are displayed in
        // the banner but NOT tracked for rollback snapshots (only User-sourced paths
        // representing the project workspace are tracked).
        let fs = &profile.filesystem;
        // R3-B-CR-01: an agent profile never reaches the environment lookup.
        let agent_profile = profile.agent.is_some();

        // Directories with read+write access
        let allow_expanded =
            expand_dynamic_tokens(&fs.allow, Some(workdir), &token_scope, TokenListKind::Grant)?;
        for path_template in &allow_expanded {
            let path = expand_profile_path(path_template, workdir, agent_profile)?;
            let shown = profile_path_display(path_template, &path);
            shield_env_template(
                path_template,
                validate_requested_dir(
                    &path,
                    "Profile",
                    &protected_roots,
                    allow_parent_of_protected,
                ),
            )?;
            let label = format!("Profile path '{}' does not exist, skipping", path_template);
            if let Some(mut cap) = shield_env_template(
                path_template,
                try_new_dir_shown(&path, AccessMode::ReadWrite, &label, &shown),
            )? {
                cap.source = CapabilitySource::Profile;
                caps.add_fs(cap);
            }
        }

        // Read-only filesystem entries (directory or file)
        let read_expanded =
            expand_dynamic_tokens(&fs.read, Some(workdir), &token_scope, TokenListKind::Grant)?;
        for path_template in &read_expanded {
            let path = expand_profile_path(path_template, workdir, agent_profile)?;
            let shown = profile_path_display(path_template, &path);
            let label = format!("Profile path '{}' does not exist, skipping", path_template);

            let reads_file = std::fs::metadata(&path)
                .map(|metadata| !metadata.is_dir())
                .unwrap_or(false);

            let maybe_cap = if reads_file {
                shield_env_template(
                    path_template,
                    validate_requested_file(
                        &path,
                        "Profile",
                        &protected_roots,
                        allow_parent_of_protected,
                    ),
                )?;
                shield_env_template(
                    path_template,
                    try_new_file_shown(&path, AccessMode::Read, &label, &shown),
                )?
            } else {
                shield_env_template(
                    path_template,
                    validate_requested_dir(
                        &path,
                        "Profile",
                        &protected_roots,
                        allow_parent_of_protected,
                    ),
                )?;
                shield_env_template(
                    path_template,
                    try_new_dir_shown(&path, AccessMode::Read, &label, &shown),
                )?
            };

            if let Some(mut cap) = maybe_cap {
                cap.source = CapabilitySource::Profile;
                caps.add_fs(cap);
            }
        }

        // Directories with write-only access
        let write_expanded =
            expand_dynamic_tokens(&fs.write, Some(workdir), &token_scope, TokenListKind::Grant)?;
        for path_template in &write_expanded {
            let path = expand_profile_path(path_template, workdir, agent_profile)?;
            let shown = profile_path_display(path_template, &path);
            shield_env_template(
                path_template,
                validate_requested_dir(
                    &path,
                    "Profile",
                    &protected_roots,
                    allow_parent_of_protected,
                ),
            )?;
            let label = format!("Profile path '{}' does not exist, skipping", path_template);
            if let Some(mut cap) = shield_env_template(
                path_template,
                try_new_dir_shown(&path, AccessMode::Write, &label, &shown),
            )? {
                cap.source = CapabilitySource::Profile;
                caps.add_fs(cap);
            }
        }

        // Single files with read+write access
        let allow_file_expanded = expand_dynamic_tokens(
            &fs.allow_file,
            Some(workdir),
            &token_scope,
            TokenListKind::Grant,
        )?;
        for path_template in &allow_file_expanded {
            let path = expand_profile_path(path_template, workdir, agent_profile)?;
            let shown = profile_path_display(path_template, &path);
            let label = format!("Profile file '{}' does not exist, skipping", path_template);
            if let Some(mut cap) = shield_env_template(
                path_template,
                try_new_profile_exact_path(
                    &path,
                    AccessMode::ReadWrite,
                    &label,
                    &shown,
                    &protected_roots,
                ),
            )? {
                // Also allow atomic-write temp files (e.g. .claude.json.tmp.PID.TS).
                // Many tools write to a temp file then rename for crash safety.
                add_atomic_write_rule(&mut caps, &cap)?;
                cap.source = CapabilitySource::Profile;
                caps.add_fs(cap);
            }
        }

        // Single files with read-only access
        let read_file_expanded = expand_dynamic_tokens(
            &fs.read_file,
            Some(workdir),
            &token_scope,
            TokenListKind::Grant,
        )?;
        for path_template in &read_file_expanded {
            let path = expand_profile_path(path_template, workdir, agent_profile)?;
            let shown = profile_path_display(path_template, &path);
            let label = format!("Profile file '{}' does not exist, skipping", path_template);
            if let Some(mut cap) = shield_env_template(
                path_template,
                try_new_profile_exact_path(
                    &path,
                    AccessMode::Read,
                    &label,
                    &shown,
                    &protected_roots,
                ),
            )? {
                cap.source = CapabilitySource::Profile;
                caps.add_fs(cap);
            }
        }

        // Single files with write-only access
        let write_file_expanded = expand_dynamic_tokens(
            &fs.write_file,
            Some(workdir),
            &token_scope,
            TokenListKind::Grant,
        )?;
        for path_template in &write_file_expanded {
            let path = expand_profile_path(path_template, workdir, agent_profile)?;
            let shown = profile_path_display(path_template, &path);
            let label = format!("Profile file '{}' does not exist, skipping", path_template);
            if let Some(mut cap) = shield_env_template(
                path_template,
                try_new_profile_exact_path(
                    &path,
                    AccessMode::Write,
                    &label,
                    &shown,
                    &protected_roots,
                ),
            )? {
                add_atomic_write_rule(&mut caps, &cap)?;
                cap.source = CapabilitySource::Profile;
                caps.add_fs(cap);
            }
        }

        // Policy patch additions
        apply_profile_dir_allows(
            &profile.policy.add_allow_readwrite,
            AccessMode::ReadWrite,
            workdir,
            &protected_roots,
            &mut caps,
            "Profile policy path",
        )?;
        apply_profile_dir_allows(
            &profile.policy.add_allow_read,
            AccessMode::Read,
            workdir,
            &protected_roots,
            &mut caps,
            "Profile policy path",
        )?;
        apply_profile_dir_allows(
            &profile.policy.add_allow_write,
            AccessMode::Write,
            workdir,
            &protected_roots,
            &mut caps,
            "Profile policy path",
        )?;

        for path_template in &fs.unix_socket {
            let path = expand_vars(path_template, workdir)?;
            validate_requested_file(
                &path,
                "Profile",
                &protected_roots,
                allow_parent_of_protected,
            )?;
            let label = format!(
                "Profile unix socket '{}' does not exist, skipping",
                path_template
            );
            if let Some(mut cap) = try_new_unix_socket_file(&path, UnixSocketMode::Connect, &label)?
            {
                cap.source = CapabilitySource::Profile;
                caps.add_unix_socket(cap);
                // Implied fs grant only when the socket grant itself
                // was accepted — the two must stay coupled so we never
                // add an fs grant for a path with no matching socket
                // grant.
                if let Some(mut cap) = try_new_file(&path, AccessMode::Read, &label)? {
                    cap.source = CapabilitySource::Profile;
                    caps.add_fs(cap);
                }
            }
        }

        for path_template in &fs.unix_socket_bind {
            let path = expand_vars(path_template, workdir)?;
            validate_requested_file(
                &path,
                "Profile",
                &protected_roots,
                allow_parent_of_protected,
            )?;
            // Dangling-symlink guard — see add_cli_unix_socket_caps.
            if path.symlink_metadata().is_ok() && !path.exists() {
                return Err(NonoError::SandboxInit(format!(
                    "Profile unix_socket_bind rejects dangling symlink \
                     (bind would punch through to the link target): '{}'",
                    path_template
                )));
            }
            let label = format!(
                "Profile unix socket '{}' does not exist, skipping",
                path_template
            );
            if let Some(mut cap) =
                try_new_unix_socket_file(&path, UnixSocketMode::ConnectBind, &label)?
            {
                cap.source = CapabilitySource::Profile;
                caps.add_unix_socket(cap);
                // Implied fs grant. See add_cli_unix_socket_caps for the
                // parent-widening rationale.
                if path.exists() {
                    if let Some(mut cap) = try_new_file(&path, AccessMode::ReadWrite, &label)? {
                        cap.source = CapabilitySource::Profile;
                        caps.add_fs(cap);
                    }
                } else if let Some(parent) = path.parent() {
                    if let Some(mut cap) = try_new_dir(parent, AccessMode::ReadWrite, &label)? {
                        cap.source = CapabilitySource::Profile;
                        caps.add_fs(cap);
                    }
                }
            }
        }

        for path_template in &fs.unix_socket_dir {
            let path = expand_vars(path_template, workdir)?;
            validate_requested_dir(
                &path,
                "Profile",
                &protected_roots,
                allow_parent_of_protected,
            )?;
            let label = format!(
                "Profile unix socket dir '{}' does not exist, skipping",
                path_template
            );
            if let Some(mut cap) = try_new_unix_socket_dir_scoped(
                &path,
                UnixSocketMode::Connect,
                SocketScope::DirChildren,
                &label,
            )? {
                cap.source = CapabilitySource::Profile;
                caps.add_unix_socket(cap);
                if let Some(mut cap) = try_new_dir(&path, AccessMode::Read, &label)? {
                    cap.source = CapabilitySource::Profile;
                    caps.add_fs(cap);
                }
            }
        }

        for path_template in &fs.unix_socket_dir_bind {
            let path = expand_vars(path_template, workdir)?;
            validate_requested_dir(
                &path,
                "Profile",
                &protected_roots,
                allow_parent_of_protected,
            )?;
            let label = format!(
                "Profile unix socket dir '{}' does not exist, skipping",
                path_template
            );
            if let Some(mut cap) = try_new_unix_socket_dir_scoped(
                &path,
                UnixSocketMode::ConnectBind,
                SocketScope::DirChildren,
                &label,
            )? {
                cap.source = CapabilitySource::Profile;
                caps.add_unix_socket(cap);
                if let Some(mut cap) = try_new_dir(&path, AccessMode::ReadWrite, &label)? {
                    cap.source = CapabilitySource::Profile;
                    caps.add_fs(cap);
                }
            }
        }

        for path_template in &fs.unix_socket_subtree {
            let path = expand_vars(path_template, workdir)?;
            validate_requested_dir(
                &path,
                "Profile",
                &protected_roots,
                allow_parent_of_protected,
            )?;
            let label = format!(
                "Profile unix socket subtree '{}' does not exist, skipping",
                path_template
            );
            if let Some(mut cap) = try_new_unix_socket_dir_scoped(
                &path,
                UnixSocketMode::Connect,
                SocketScope::DirSubtree,
                &label,
            )? {
                cap.source = CapabilitySource::Profile;
                caps.add_unix_socket(cap);
                if let Some(mut cap) = try_new_dir(&path, AccessMode::Read, &label)? {
                    cap.source = CapabilitySource::Profile;
                    caps.add_fs(cap);
                }
            }
        }

        for path_template in &fs.unix_socket_subtree_bind {
            let path = expand_vars(path_template, workdir)?;
            validate_requested_dir(
                &path,
                "Profile",
                &protected_roots,
                allow_parent_of_protected,
            )?;
            let label = format!(
                "Profile unix socket subtree '{}' does not exist, skipping",
                path_template
            );
            if let Some(mut cap) = try_new_unix_socket_dir_scoped(
                &path,
                UnixSocketMode::ConnectBind,
                SocketScope::DirSubtree,
                &label,
            )? {
                cap.source = CapabilitySource::Profile;
                caps.add_unix_socket(cap);
                if let Some(mut cap) = try_new_dir(&path, AccessMode::ReadWrite, &label)? {
                    cap.source = CapabilitySource::Profile;
                    caps.add_fs(cap);
                }
            }
        }

        // Additional profile filesystem grants (canonical fields
        // `filesystem.deny` / `filesystem.bypass_protection` + historical
        // drain sources `filesystem.allow` / `.read` / `.write`). The core
        // allow/read/write entries are already applied above — these branches
        // apply the remaining deny and deny-command surfaces.
        // Fork-side note: field is `profile.policy.add_deny_access` per Phase 36-01b rename.
        //
        // R2 WR-03: each raw entry is expanded on its own so the deny gate
        // judges glob syntax on what the user wrote (`raw`), never on the
        // expansion (a `$WORKDIR` such as `proj [v2]` is literal text).
        //
        // R3 CR-05: BOTH profile deny lists reach the DenySet. The canonical
        // schema key `filesystem.deny` was validated at load and applied by
        // the daemon resolver, but `nono run` used to read only
        // `policy.add_deny_access`, so a profile `filesystem.deny` had no
        // effect (no Seatbelt deny, no overlap refusal). Every profile deny
        // source is listed in `profile_deny_sources` so a test can prove none
        // is dropped.
        for raw in profile_deny_sources(profile)
            .into_iter()
            .flat_map(|(_, entries)| entries.iter())
        {
            let add_deny_access_expanded = expand_dynamic_tokens(
                std::slice::from_ref(raw),
                Some(workdir),
                &token_scope,
                TokenListKind::Deny,
            )?;
            for path_template in &add_deny_access_expanded {
                let path = expand_profile_path(path_template, workdir, agent_profile)?;
                let path_str = path.to_str().ok_or_else(|| {
                    NonoError::ConfigParse(format!(
                        "Profile deny path contains non-UTF-8 bytes: {}",
                        profile_path_display(path_template, &path)
                    ))
                })?;
                shield_env_template(
                    path_template,
                    policy::add_expanded_deny_entry(raw, path_str, &mut caps, &mut resolved.deny),
                )?;
            }
        }

        for cmd in &profile.policy.add_deny_commands {
            caps.add_blocked_command(cmd);
        }

        // Only block is written here — proxy mode is set by start_proxy_runtime
        // once the proxy has a real port. Per upstream 72bcfd66 (#1225): remove
        // the ProxyOnly { port: 0 } placeholder; NetworkIntent carries the intent.
        if profile.network.block {
            caps.set_network_blocked(true);
        }

        // Localhost IPC ports from profile
        for port in &profile.network.open_port {
            caps.add_localhost_port(*port);
        }

        // Localhost IPC port ranges from profile. Already validated
        // (start<=end, macOS cumulative cap) by profile_runtime.rs's
        // prepare_profile_with_context before this point is ever reached.
        for &[start, end] in &profile.network.open_port_range {
            caps.add_localhost_port_range(start, end)?;
        }

        // Outbound TCP connect port allowlist from profile (Linux Landlock V4+ only)
        #[cfg(target_os = "macos")]
        if !profile.network.connect_port.is_empty() {
            return Err(NonoError::UnsupportedPlatform(
                "profile `connect_port` is not supported on macOS: Seatbelt cannot filter by TCP \
                 port. Use `allow_domain` for host-level filtering, or ProxyOnly mode."
                    .to_string(),
            ));
        }
        #[cfg(not(target_os = "macos"))]
        for port in &profile.network.connect_port {
            caps.add_tcp_connect_port(*port);
        }

        // Apply allowed commands from profile
        for cmd in &profile.security.allowed_commands {
            caps.add_allowed_command(cmd.as_str());
        }

        // Plan 36-01b: canonical `commands.{allow,deny}` section per upstream
        // f0abd413 (v0.47.0). Wired here so that
        // `{"commands": {"deny": ["rm"]}}` profiles take effect at runtime
        // instead of silently no-opping. Fixes CR-01 (REVIEW.md): the
        // canonical section deserialised but was never read by
        // `CapabilitySet::from_profile`.
        for cmd in &profile.commands.allow {
            caps.add_allowed_command(cmd.clone());
        }
        for cmd in &profile.commands.deny {
            caps.add_blocked_command(cmd);
        }

        // Apply signal mode from profile (None defaults to Isolated)
        let mode = profile
            .security
            .signal_mode
            .map(nono::SignalMode::from)
            .unwrap_or_default();
        caps = caps.set_signal_mode(mode);

        // Apply process inspection mode from profile (None defaults to Isolated)
        let process_info_mode = profile
            .security
            .process_info_mode
            .map(nono::ProcessInfoMode::from)
            .unwrap_or_default();
        caps.set_process_info_mode_mut(process_info_mode);

        // Apply IPC mode from profile (None defaults to SharedMemoryOnly)
        let ipc_mode = profile
            .security
            .ipc_mode
            .map(nono::IpcMode::from)
            .unwrap_or_default();
        caps.set_ipc_mode_mut(ipc_mode);

        // Apply CLI overrides (CLI args take precedence)
        add_cli_overrides(&mut caps, args, allow_parent_of_protected)?;

        // Expand profile-level bypass_protection paths for finalize_caps.
        // Existing override targets must fail closed in apply_deny_overrides
        // when they lack a matching user-intent grant. Non-existent paths are
        // skipped here to preserve platform-specific built-in profiles whose
        // grants are intentionally absent on other OSes.
        let mut profile_overrides = Vec::with_capacity(profile.policy.bypass_protection.len());
        let bypass_protection_expanded = expand_dynamic_tokens(
            &profile.policy.bypass_protection,
            Some(workdir),
            &token_scope,
            TokenListKind::Grant,
        )?;
        for path_template in &bypass_protection_expanded {
            let path = expand_profile_path(path_template, workdir, agent_profile)?;
            if path.exists() {
                profile_overrides.push(path);
            }
        }

        let blocked_grants = finalize_caps(
            &mut caps,
            &mut resolved,
            &loaded_policy,
            args,
            &profile_overrides,
        )?;

        let glob_roots = resolved.deny.glob_roots().to_vec();
        Ok(PreparedCaps {
            caps,
            needs_unlink_overrides: resolved.needs_unlink_overrides,
            glob_roots,
            deny_paths: resolved.deny.into_paths(),
            blocked_grants,
        })
    }
}

/// Every profile-level list of deny path entries, labelled by its schema key
/// (R3 CR-05). `from_profile` routes each through the same deny gate, so a
/// deny list missing here is a deny silently dropped by `nono run`. Policy
/// groups (`security.groups`) are resolved separately by
/// `policy::resolve_groups`.
fn profile_deny_sources(profile: &Profile) -> [(&'static str, &[String]); 2] {
    [
        ("filesystem.deny", profile.filesystem.deny.as_slice()),
        (
            "policy.add_deny_access",
            profile.policy.add_deny_access.as_slice(),
        ),
    ]
}

/// Shared finalization: deny overrides, overlap validation, keychain exception, dedup.
///
/// Called by both `from_args()` and `from_profile()` after all grants are added.
/// Caller must still call `apply_unlink_overrides()` after CWD and any other
/// writable paths are added, if `resolved.needs_unlink_overrides` is true.
fn finalize_caps(
    caps: &mut CapabilitySet,
    resolved: &mut policy::ResolvedGroups,
    loaded_policy: &policy::Policy,
    args: &SandboxArgs,
    profile_bypass_protection: &[PathBuf],
) -> Result<Vec<(PathBuf, Option<String>)>> {
    // Apply profile-level deny overrides first, then CLI overrides.
    // Profile overrides come from `policy.bypass_protection` in the profile JSON.
    // CLI `--bypass-protection` flags are applied on top.
    policy::apply_deny_overrides(profile_bypass_protection, &mut resolved.deny, caps)?;
    policy::apply_deny_overrides(&args.bypass_protection, &mut resolved.deny, caps)?;

    if !resolved.deny.glob_roots().is_empty() {
        tracing::debug!(
            "{} glob deny root(s) recorded (launch-time assertion)",
            resolved.deny.glob_roots().len()
        );
    }

    // Remove exact file grants for the deny paths that remain after overrides.
    // This lets profile deny patches override inherited file capabilities while
    // preserving `--override-deny` validation against the original grant set.
    caps.remove_exact_file_caps_for_paths(resolved.deny.paths());

    // Validate deny/allow overlaps (hard-fail on Linux where Landlock cannot enforce denies)
    policy::validate_deny_overlaps(&resolved.deny, caps)?;

    // On macOS, collect user-granted paths that are silently blocked by deny
    // rules so the caller can surface them as one folded line in the capability
    // summary (rather than a wall of per-path warnings). Seatbelt deny rules
    // override earlier allow rules for content access, so the user's
    // --allow/--read/--write has no effect without --bypass-protection.
    let blocked_grants = if cfg!(target_os = "macos") {
        policy::find_denied_user_grants(resolved.deny.paths(), caps, loaded_policy)
    } else {
        Vec::new()
    };

    // Keep broad keychain deny groups active, but allow explicit
    // keychain DB read grants (profile/CLI) on macOS.
    policy::apply_macos_keychain_db_exception(caps);

    // Deduplicate capabilities
    caps.deduplicate();

    Ok(blocked_grants)
}

fn apply_cli_network_mode(caps: &mut CapabilitySet, args: &SandboxArgs) {
    if args.block_net {
        caps.set_network_blocked(true);
    } else if args.allow_net {
        caps.set_network_mode_mut(nono::NetworkMode::AllowAll);
    }
    // Upstream 72bcfd66 (#1225): removed ProxyOnly { port: 0 } placeholder.
    // Proxy mode is set by start_proxy_runtime once the proxy has a real port.
}

/// Apply CLI argument overrides on top of existing capabilities.
///
/// CLI directory args are always added, even if the path is already covered by
/// a profile or group capability. The subsequent `deduplicate()` call resolves
/// conflicts using source priority (User wins over Group/System) and merges
/// complementary access modes (Read + Write = ReadWrite).
fn add_cli_overrides(
    caps: &mut CapabilitySet,
    args: &SandboxArgs,
    allow_parent_of_protected: bool,
) -> Result<()> {
    let protected_roots = ProtectedRoots::from_defaults()?;

    // Additional directories from CLI
    for path in &args.allow {
        validate_requested_dir(path, "CLI", &protected_roots, allow_parent_of_protected)?;
        if let Some(cap) = try_new_dir(path, AccessMode::ReadWrite, "Skipping non-existent path")? {
            caps.add_fs(cap);
        }
    }

    for path in &args.read {
        validate_requested_dir(path, "CLI", &protected_roots, allow_parent_of_protected)?;
        if let Some(cap) = try_new_dir(path, AccessMode::Read, "Skipping non-existent path")? {
            caps.add_fs(cap);
        }
    }

    for path in &args.write {
        validate_requested_dir(path, "CLI", &protected_roots, allow_parent_of_protected)?;
        if let Some(cap) = try_new_dir(path, AccessMode::Write, "Skipping non-existent path")? {
            caps.add_fs(cap);
        }
    }

    // Additional files from CLI
    for path in &args.allow_file {
        validate_requested_file(path, "CLI", &protected_roots, allow_parent_of_protected)?;
        if let Some(cap) = try_new_file(path, AccessMode::ReadWrite, "Skipping non-existent file")?
        {
            add_atomic_write_rule(caps, &cap)?;
            caps.add_fs(cap);
        }
    }

    for path in &args.read_file {
        validate_requested_file(path, "CLI", &protected_roots, allow_parent_of_protected)?;
        if let Some(cap) = try_new_file(path, AccessMode::Read, "Skipping non-existent file")? {
            caps.add_fs(cap);
        }
    }

    for path in &args.write_file {
        validate_requested_file(path, "CLI", &protected_roots, allow_parent_of_protected)?;
        if let Some(cap) = try_new_file(path, AccessMode::Write, "Skipping non-existent file")? {
            add_atomic_write_rule(caps, &cap)?;
            caps.add_fs(cap);
        }
    }

    // AF_UNIX socket capabilities from CLI overrides.
    add_cli_unix_socket_caps(caps, args, &protected_roots, allow_parent_of_protected)?;

    // CLI network flags override profile network settings.
    apply_cli_network_mode(caps, args);

    // Localhost IPC ports from CLI
    for port in &args.allow_port {
        caps.add_localhost_port(*port);
    }

    // Outbound TCP connect port allowlist from CLI (Linux Landlock V4+ only)
    #[cfg(target_os = "macos")]
    if !args.allow_connect_port.is_empty() {
        return Err(NonoError::UnsupportedPlatform(
            "--allow-connect-port is not supported on macOS: Seatbelt cannot filter by TCP port. \
             Use --allow-domain for host-level filtering, or ProxyOnly mode."
                .to_string(),
        ));
    }
    #[cfg(not(target_os = "macos"))]
    for port in &args.allow_connect_port {
        caps.add_tcp_connect_port(*port);
    }

    // Command allow/block from CLI
    for cmd in &args.allow_command {
        caps.add_allowed_command(cmd.clone());
    }

    for cmd in &args.block_command {
        caps.add_blocked_command(cmd);
    }

    // --allow-gpu CLI override (D-12 upstream parity port).
    //
    // On Windows, the warning fires and the capability is deliberately NOT
    // added — the Windows sandbox state is byte-identical with and without
    // the flag (D-21 invariant).
    args.warn_if_allow_gpu_unsupported_on_platform();
    #[cfg(not(target_os = "windows"))]
    if args.allow_gpu {
        caps.set_gpu(true);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nono::SocketScope;
    use tempfile::tempdir;

    fn json_string(path: &Path) -> String {
        serde_json::to_string(&path.display().to_string()).expect("json path")
    }

    fn with_env_lock<T>(f: impl FnOnce() -> T) -> T {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        f()
    }

    fn from_args_locked(args: &SandboxArgs) -> Result<(CapabilitySet, bool)> {
        with_env_lock(|| {
            CapabilitySet::from_args(args).map(|prepared| {
                let PreparedCaps {
                    caps,
                    needs_unlink_overrides,
                    ..
                } = prepared;
                (caps, needs_unlink_overrides)
            })
        })
    }

    fn from_profile_locked(
        profile: &crate::profile::Profile,
        workdir: &Path,
        args: &SandboxArgs,
    ) -> Result<(CapabilitySet, bool)> {
        with_env_lock(|| {
            CapabilitySet::from_profile(profile, workdir, args).map(|prepared| {
                let PreparedCaps {
                    caps,
                    needs_unlink_overrides,
                    ..
                } = prepared;
                (caps, needs_unlink_overrides)
            })
        })
    }

    fn sandbox_args() -> SandboxArgs {
        SandboxArgs::default()
    }

    #[test]
    fn test_from_args_basic() {
        let dir = tempdir().expect("Failed to create temp dir");

        let args = SandboxArgs {
            allow: vec![dir.path().to_path_buf()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("Failed to build caps");
        assert!(caps.has_fs());
        assert!(!caps.is_network_blocked());
    }

    #[test]
    fn test_from_args_network_blocked() {
        let args = SandboxArgs {
            block_net: true,
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("Failed to build caps");
        assert!(caps.is_network_blocked());
    }

    #[test]
    fn test_from_args_with_commands() {
        let args = SandboxArgs {
            bypass_protection: vec![],
            allow_command: vec!["rm".to_string()],
            block_command: vec!["custom".to_string()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("Failed to build caps");
        assert!(caps.allowed_commands().contains(&"rm".to_string()));
        assert!(caps.blocked_commands().contains(&"custom".to_string()));
    }

    #[test]
    fn test_from_args_rejects_protected_state_subtree() {
        with_env_lock(|| {
            let protected_subtree = ProtectedRoots::from_defaults()
                .expect("protected roots")
                .as_paths()
                .first()
                .expect("at least one protected root")
                .join("rollbacks");

            let args = SandboxArgs {
                allow: vec![protected_subtree],
                ..sandbox_args()
            };

            let err =
                CapabilitySet::from_args(&args).expect_err("must reject protected state path");
            assert!(
                err.to_string()
                    .contains("overlaps protected nono state root"),
                "unexpected error: {err}",
            );
        });
    }

    #[test]
    fn test_from_args_uses_default_profile_groups_for_runtime_policy() {
        with_env_lock(|| {
            let args = sandbox_args();
            let PreparedCaps { caps, .. } =
                CapabilitySet::from_args(&args).expect("build caps from args");

            let policy = crate::policy::load_embedded_policy().expect("load embedded policy");
            let default_groups = default_profile_groups().expect("get default profile groups");
            let deny_paths = crate::policy::resolve_deny_paths_for_groups(&policy, &default_groups)
                .expect("resolve deny paths");

            crate::policy::validate_deny_overlaps(
                &crate::deny_model::DenySet::from_parts(deny_paths, Vec::new()),
                &caps,
            )
            .expect("from_args caps should match default profile deny policy");
        });
    }

    // --allow-gpu wiring (D-12 upstream parity port).
    //
    // T-20-04-05 Windows-invariance regression guards:
    // On Windows, the CapabilitySet produced from `from_args` MUST have
    // `gpu() == false` regardless of the CLI flag. The enforcement layer
    // (CLI warning) lives in cli.rs; the capability bit is deliberately
    // NOT set so the Windows sandbox backend (sandbox/windows.rs) never
    // observes a GPU-related capability.

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_from_args_allow_gpu_sets_capability_on_unix() {
        let args = SandboxArgs {
            allow_gpu: true,
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("build caps with --allow-gpu");
        assert!(
            caps.gpu(),
            "on Linux/macOS, --allow-gpu must set CapabilitySet::gpu()"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_from_args_allow_gpu_is_noop_on_windows() {
        let args = SandboxArgs {
            allow_gpu: true,
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("build caps with --allow-gpu");
        assert!(
            !caps.gpu(),
            "D-21 invariant: on Windows --allow-gpu must NOT set CapabilitySet::gpu() \
             (the WFP + Job Object backend has no GPU primitive)"
        );
    }

    #[test]
    fn test_from_args_without_allow_gpu_never_sets_capability() {
        let args = SandboxArgs {
            allow_gpu: false,
            ..sandbox_args()
        };
        let (caps, _) = from_args_locked(&args).expect("build caps");
        assert!(
            !caps.gpu(),
            "T-20-04-01: without --allow-gpu the GPU bit must not be set"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_from_args_windows_sandbox_state_invariant_with_vs_without_allow_gpu() {
        // D-21 must-have proof: the Windows sandbox state (captured via
        // SandboxState::from_caps) is byte-identical with and without
        // --allow-gpu. The GPU bit lives outside SandboxState by design,
        // so even structurally no Windows sandbox capability changes.
        use nono::SandboxState;

        let args_on = SandboxArgs {
            allow_gpu: true,
            ..sandbox_args()
        };
        let args_off = SandboxArgs {
            allow_gpu: false,
            ..sandbox_args()
        };

        let (caps_on, _) = from_args_locked(&args_on).expect("build on");
        let (caps_off, _) = from_args_locked(&args_off).expect("build off");

        let state_on = SandboxState::from_caps(&caps_on)
            .to_json()
            .expect("serialize on");
        let state_off = SandboxState::from_caps(&caps_off)
            .to_json()
            .expect("serialize off");

        assert_eq!(
            state_on, state_off,
            "Windows sandbox state must be byte-identical with and without --allow-gpu"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_from_args_skips_linux_temp_root_when_home_is_nested() {
        // Use `keep()` so the temp dir is NOT auto-deleted. Tests that call
        // `tempdir()` concurrently (without the env lock) may create dirs
        // inside our temp_root while TMPDIR points to it. If we deleted it,
        // those dirs would vanish and cause flaky failures.
        let temp_root = tempdir().expect("tmpdir").keep();
        let home = temp_root.join("home");
        let allowed = temp_root.join("other");
        std::fs::create_dir_all(&home).expect("create home");
        std::fs::create_dir_all(&allowed).expect("create allowed dir");

        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };

        let home_str = home.to_string_lossy().into_owned();
        let tmpdir_str = temp_root.to_string_lossy().into_owned();
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("HOME", home_str.as_str()),
            ("TMPDIR", tmpdir_str.as_str()),
        ]);

        let args = SandboxArgs {
            allow: vec![allowed.clone()],
            ..sandbox_args()
        };

        let result = CapabilitySet::from_args(&args);

        let PreparedCaps { caps, .. } = result.expect(
            "from_args should succeed when HOME is nested under TMPDIR and the user grants a sibling path",
        );
        let allowed_canonical = allowed.canonicalize().expect("canonicalize allowed dir");
        assert!(
            caps.fs_capabilities()
                .iter()
                .any(|cap| !cap.is_file && cap.resolved == allowed_canonical),
            "explicit user grant under TMPDIR should still be present"
        );
    }

    #[test]
    fn test_from_profile_allowed_commands() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("rm-test.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "rm-test" },
                "filesystem": { "allow": ["/tmp"] },
                "security": { "allowed_commands": ["rm", "shred"] }
            }"#,
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");
        assert!(
            caps.allowed_commands().contains(&"rm".to_string()),
            "profile allowed_commands should include 'rm'"
        );
        assert!(
            caps.allowed_commands().contains(&"shred".to_string()),
            "profile allowed_commands should include 'shred'"
        );
    }

    /// CR-01 regression (REVIEW.md, Plan 36-01b): the canonical
    /// `commands.{allow,deny}` profile section must wire into
    /// `CapabilitySet::from_profile`. Before the fix, this profile
    /// section deserialised but was never read, silently no-opping
    /// security-relevant deny rules (fail-open).
    #[test]
    fn test_from_profile_commands_allow_deny_canonical_section() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("commands-canonical.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "commands-canonical" },
                "filesystem": { "allow": ["/tmp"] },
                "commands": {
                    "allow": ["git", "cargo"],
                    "deny": ["rm", "dd"]
                }
            }"#,
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        // Canonical `commands.allow` must appear in allowed_commands().
        assert!(
            caps.allowed_commands().contains(&"git".to_string()),
            "profile commands.allow should include 'git' (CR-01)"
        );
        assert!(
            caps.allowed_commands().contains(&"cargo".to_string()),
            "profile commands.allow should include 'cargo' (CR-01)"
        );

        // Canonical `commands.deny` must appear in blocked_commands().
        // This is the security-correctness invariant: a profile that says
        // "deny rm" must structurally deny `rm`, not silently allow it.
        assert!(
            caps.blocked_commands().contains(&"rm".to_string()),
            "profile commands.deny should include 'rm' (CR-01 fail-secure)"
        );
        assert!(
            caps.blocked_commands().contains(&"dd".to_string()),
            "profile commands.deny should include 'dd' (CR-01 fail-secure)"
        );
    }

    #[test]
    fn test_from_profile_filesystem_read_accepts_file_paths() {
        let dir = tempdir().expect("tmpdir");
        let read_file = dir.path().join("config.txt");
        std::fs::write(&read_file, "token=123").expect("write file");

        let profile_path = dir.path().join("read-file-profile.json");
        // Use json_string() to emit a properly-escaped JSON string literal
        // for the path. On Windows `read_file.display()` is a path like
        // `C:\Users\...\config.txt` whose backslashes form invalid JSON
        // escape sequences (`\U`, `\c`) when inlined into the raw string.
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                "meta": {{ "name": "read-file-profile" }},
                "filesystem": {{ "read": [{read}] }}
            }}"#,
                read = json_string(&read_file),
            ),
        )
        .expect("write profile");

        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");
        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");
        let resolved_file = read_file.canonicalize().expect("canonicalize file");

        assert!(
            caps.fs_capabilities().iter().any(|cap| {
                cap.is_file && cap.access == AccessMode::Read && cap.resolved == resolved_file
            }),
            "filesystem.read file entries should be granted as read-only file capabilities"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_from_profile_allow_file_keeps_missing_exact_file_on_macos() {
        let dir = tempdir().expect("tmpdir");
        let missing_file = dir.path().join("future.lock");
        let expected_resolved = dir.path().canonicalize().expect("canonicalize dir").join(
            missing_file
                .file_name()
                .expect("future file should have file name"),
        );

        let profile_path = dir.path().join("missing-file-profile.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                "meta": {{ "name": "missing-file-profile" }},
                "filesystem": {{ "allow_file": ["{}"] }}
            }}"#,
                missing_file.display()
            ),
        )
        .expect("write profile");

        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");
        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        assert!(
            caps.fs_capabilities().iter().any(|cap| {
                cap.is_file
                    && cap.access == AccessMode::ReadWrite
                    && cap.original == missing_file
                    && cap.resolved == expected_resolved
            }),
            "macOS profiles should preserve explicit missing exact-file grants"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_from_args_allow_file_resolves_parent_symlinks_for_missing_file_on_macos() {
        let dir = tempdir().expect("tmpdir");
        let target_dir = dir.path().join("target");
        let link_dir = dir.path().join("link");
        std::fs::create_dir_all(&target_dir).expect("create target dir");
        std::os::unix::fs::symlink(&target_dir, &link_dir).expect("create symlink");

        let missing_file = link_dir.join("future.lock");
        let resolved_file = target_dir
            .canonicalize()
            .expect("canonicalize target dir")
            .join("future.lock");
        let args = SandboxArgs {
            allow_file: vec![missing_file.clone()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("build caps");

        assert!(
            caps.fs_capabilities().iter().any(|cap| {
                cap.is_file
                    && cap.access == AccessMode::ReadWrite
                    && cap.original == missing_file
                    && cap.resolved == resolved_file
            }),
            "macOS CLI exact-file grants should preserve original path and resolve parent symlinks"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_from_profile_allow_file_falls_back_to_exact_directory_when_present() {
        let dir = tempdir().expect("tmpdir");
        let lock_dir = dir.path().join("claude.lock");
        std::fs::create_dir_all(&lock_dir).expect("create lock dir");
        let resolved_dir = lock_dir.canonicalize().expect("canonicalize lock dir");
        let child = lock_dir.join("nested.txt");

        let profile_path = dir.path().join("lock-dir-profile.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                "meta": {{ "name": "lock-dir-profile" }},
                "filesystem": {{ "allow_file": ["{}"] }}
            }}"#,
                lock_dir.display()
            ),
        )
        .expect("write profile");

        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");
        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        assert!(
            caps.fs_capabilities().iter().any(|cap| {
                cap.is_file
                    && cap.access == AccessMode::ReadWrite
                    && cap.original == lock_dir
                    && cap.resolved == resolved_dir
            }),
            "macOS profiles should preserve exact-path semantics when an allow_file entry resolves to a directory"
        );
        assert!(
            !caps.path_covered(&child),
            "exact-path fallback must not recursively cover descendants"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn test_from_profile_allow_file_rejects_directory_when_exact_dir_unsupported() {
        let dir = tempdir().expect("tmpdir");
        let lock_dir = dir.path().join("claude.lock");
        std::fs::create_dir_all(&lock_dir).expect("create lock dir");

        let profile_path = dir.path().join("lock-dir-profile.json");
        // Use json_string() to emit a properly-escaped JSON string literal
        // for the path. On Windows `lock_dir.display()` is a path like
        // `C:\Users\...\claude.lock` whose backslashes form invalid JSON
        // escape sequences when inlined into the raw string.
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                "meta": {{ "name": "lock-dir-profile" }},
                "filesystem": {{ "allow_file": [{lock}] }}
            }}"#,
                lock = json_string(&lock_dir),
            ),
        )
        .expect("write profile");

        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");
        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let err = from_profile_locked(&profile, workdir.path(), &args).expect_err("should fail");
        assert!(
            matches!(err, NonoError::ExpectedFile(ref p) if p == &lock_dir),
            "expected exact-file entries resolving to directories to fail closed, got: {err}"
        );
    }

    #[test]
    fn test_from_profile_policy_exclude_groups_removes_non_required_group() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("exclude-groups.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "exclude-groups" },
                "filesystem": { "allow": ["/tmp"] },
                "policy": {
                    "exclude_groups": ["dangerous_commands", "dangerous_commands_linux"]
                }
            }"#,
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");
        assert!(
            !caps.blocked_commands().contains(&"rm".to_string()),
            "excluded dangerous_commands should remove rm from blocked commands"
        );
        assert!(
            !caps.blocked_commands().contains(&"shred".to_string()),
            "excluded dangerous_commands_linux should remove shred from blocked commands"
        );
    }

    #[test]
    fn test_from_loaded_profile_extends_default_respects_excluded_blocked_commands() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("no-dangerous-commands.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "no-dangerous-commands", "version": "1.0.0" },
                "extends": "default",
                "policy": {
                    "exclude_groups": [
                        "dangerous_commands",
                        "dangerous_commands_linux",
                        "dangerous_commands_macos"
                    ]
                },
                "workdir": { "access": "readwrite" }
            }"#,
        )
        .expect("write profile");

        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");
        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();
        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        assert!(
            !caps.blocked_commands().contains(&"rm".to_string()),
            "excluded dangerous_commands should remove rm from blocked commands"
        );
        assert!(
            !caps.blocked_commands().contains(&"shred".to_string()),
            "excluded dangerous_commands_linux should remove shred from blocked commands"
        );
    }

    #[test]
    fn test_from_profile_policy_add_allow_paths_add_capabilities() {
        let dir = tempdir().expect("tmpdir");
        let read_dir = dir.path().join("read-dir");
        let write_dir = dir.path().join("write-dir");
        let rw_dir = dir.path().join("rw-dir");
        std::fs::create_dir_all(&read_dir).expect("mkdir read");
        std::fs::create_dir_all(&write_dir).expect("mkdir write");
        std::fs::create_dir_all(&rw_dir).expect("mkdir rw");

        let profile_path = dir.path().join("policy-adds.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "policy-adds" }},
                    "policy": {{
                        "add_allow_read": [{read}],
                        "add_allow_write": [{write}],
                        "add_allow_readwrite": [{readwrite}]
                    }}
                }}"#,
                read = json_string(&read_dir),
                write = json_string(&write_dir),
                readwrite = json_string(&rw_dir),
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        let read_canonical = read_dir.canonicalize().expect("canonicalize read");
        let write_canonical = write_dir.canonicalize().expect("canonicalize write");
        let rw_canonical = rw_dir.canonicalize().expect("canonicalize rw");

        let read_cap = caps
            .fs_capabilities()
            .iter()
            .find(|c| c.resolved == read_canonical)
            .expect("read dir cap");
        let write_cap = caps
            .fs_capabilities()
            .iter()
            .find(|c| c.resolved == write_canonical)
            .expect("write dir cap");
        let rw_cap = caps
            .fs_capabilities()
            .iter()
            .find(|c| c.resolved == rw_canonical)
            .expect("rw dir cap");

        assert_eq!(read_cap.access, AccessMode::Read);
        assert_eq!(write_cap.access, AccessMode::Write);
        assert_eq!(rw_cap.access, AccessMode::ReadWrite);
    }

    /// Regression test for the `--allow-cwd` deny-bypass bug.
    ///
    /// WPATH-01: a glob `add_deny_access` entry in a profile expands to literal
    /// matches in `PreparedCaps::deny_paths` and is recorded as a distinct
    /// glob root (never as a literal deny of the prefix directory).
    #[test]
    fn test_prepared_caps_glob_deny_entry_yields_matches_and_root() {
        let dir = tempdir().expect("tmpdir");
        let workdir = dir.path().join("project");
        let secrets = workdir.join("secrets");
        std::fs::create_dir_all(&secrets).expect("mkdir secrets");
        std::fs::write(secrets.join("a.key"), b"x").expect("write a.key");
        std::fs::write(secrets.join("b.txt"), b"x").expect("write b.txt");
        let canonical_secrets = secrets.canonicalize().expect("canonicalize");

        let pattern = format!("{}/*.key", secrets.display());
        let profile_json = serde_json::json!({
            "meta": { "name": "glob-deny" },
            "policy": {
                "exclude_groups": ["system_write_linux"],
                "add_deny_access": [pattern]
            }
        });
        let profile_path = dir.path().join("glob-deny.json");
        std::fs::write(&profile_path, profile_json.to_string()).expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        with_env_lock(|| {
            let prepared = CapabilitySet::from_profile(&profile, &workdir, &sandbox_args())
                .expect("profile builds");
            assert!(
                prepared
                    .deny_paths
                    .iter()
                    .any(|p| nono::paths_eq(p, &canonical_secrets.join("a.key"))),
                "glob match must be a literal deny path: {:?}",
                prepared.deny_paths
            );
            assert!(!prepared
                .deny_paths
                .iter()
                .any(|p| nono::paths_eq(p, &canonical_secrets.join("b.txt"))));
            assert!(
                !prepared
                    .deny_paths
                    .iter()
                    .any(|p| nono::paths_eq(p, &canonical_secrets)),
                "glob root must not be a literal deny path"
            );
            assert_eq!(prepared.glob_roots.len(), 1);
            assert!(nono::paths_eq(
                &prepared.glob_roots[0].root,
                &canonical_secrets
            ));
        });
    }

    /// R2 WR-03: a profile `$WORKDIR` deny run from a working directory whose
    /// name contains `[ ] { }` is accepted (the expansion is literal text,
    /// not glob syntax), for both a literal and a glob deny entry.
    #[test]
    fn test_profile_deny_under_bracketed_workdir_is_accepted() {
        let dir = tempdir().expect("tmpdir");
        let workdir = dir.path().join("proj [v2] {x}");
        let secrets = workdir.join("secrets");
        std::fs::create_dir_all(&secrets).expect("mkdir secrets");
        std::fs::write(secrets.join("a.key"), b"x").expect("write a.key");
        let canonical_secrets = secrets.canonicalize().expect("canonicalize");

        let profile_json = serde_json::json!({
            "meta": { "name": "bracket-workdir" },
            "policy": {
                "exclude_groups": ["system_write_linux"],
                "add_deny_access": ["$WORKDIR/.env", "$WORKDIR/secrets/*.key"]
            }
        });
        let profile_path = dir.path().join("bracket-workdir.json");
        std::fs::write(&profile_path, profile_json.to_string()).expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        with_env_lock(|| {
            let prepared = CapabilitySet::from_profile(&profile, &workdir, &sandbox_args())
                .expect("a bracketed workdir must not be judged as glob syntax");
            assert!(
                prepared
                    .deny_paths
                    .iter()
                    .any(|p| nono::paths_eq(p, &canonical_secrets.join("a.key"))),
                "{:?}",
                prepared.deny_paths
            );
            assert_eq!(prepared.glob_roots.len(), 1);
            assert!(prepared.deny_paths.iter().any(|p| p.ends_with(".env")));
        });
    }

    /// R3 CR-05: every profile deny source reaches the DenySet that `nono
    /// run` enforces. For each source listed by `profile_deny_sources`, a
    /// profile carrying one entry under that schema key (and nothing else)
    /// must produce that path as a literal deny AND a glob root for a glob
    /// entry. A source dropped from `from_profile` fails here.
    #[test]
    fn every_profile_deny_source_reaches_the_deny_set() {
        let sources: Vec<&'static str> = profile_deny_sources(&Profile::default())
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert!(sources.contains(&"filesystem.deny"), "{sources:?}");
        assert!(sources.contains(&"policy.add_deny_access"), "{sources:?}");

        for key in sources {
            let dir = tempdir().expect("tmpdir");
            let workdir = dir.path().join("proj");
            let secret = workdir.join("secret");
            let keys = workdir.join("keys");
            std::fs::create_dir_all(&secret).expect("mkdir secret");
            std::fs::create_dir_all(&keys).expect("mkdir keys");
            std::fs::write(keys.join("a.key"), b"x").expect("write a.key");
            let canonical_secret = secret.canonicalize().expect("canonicalize");
            let canonical_key = keys.join("a.key").canonicalize().expect("canonicalize");

            let (section, field) = key.split_once('.').expect("section.field");
            let mut profile_json = serde_json::json!({
                "meta": { "name": "deny-source" },
                "policy": { "exclude_groups": ["system_write_linux"] }
            });
            let entries = serde_json::json!(["$WORKDIR/secret", "$WORKDIR/keys/*.key"]);
            let object = profile_json
                .as_object_mut()
                .expect("object")
                .entry(section.to_string())
                .or_insert_with(|| serde_json::json!({}));
            object
                .as_object_mut()
                .expect("section object")
                .insert(field.to_string(), entries);

            let profile_path = dir.path().join("deny-source.json");
            std::fs::write(&profile_path, profile_json.to_string()).expect("write profile");
            let profile =
                crate::profile::load_profile_from_path(&profile_path).expect("load profile");

            with_env_lock(|| {
                let prepared = CapabilitySet::from_profile(&profile, &workdir, &sandbox_args())
                    .unwrap_or_else(|e| panic!("{key}: {e}"));
                assert!(
                    prepared
                        .deny_paths
                        .iter()
                        .any(|p| nono::paths_eq(p, &canonical_secret)),
                    "{key}: literal deny dropped: {:?}",
                    prepared.deny_paths
                );
                assert!(
                    prepared
                        .deny_paths
                        .iter()
                        .any(|p| nono::paths_eq(p, &canonical_key)),
                    "{key}: glob match dropped: {:?}",
                    prepared.deny_paths
                );
                assert_eq!(prepared.glob_roots.len(), 1, "{key}: glob root dropped");
            });
        }
    }

    /// Every array-valued key in a profile JSON schema, as a dotted path
    /// (`*` for a map's values). Follows `$ref`, `anyOf`/`oneOf`/`allOf`
    /// (so keys under nullable sections are found) and
    /// `additionalProperties`; independent of serde defaults and
    /// `skip_serializing_if`.
    fn schema_array_keys(schema: &serde_json::Value) -> Vec<String> {
        fn walk(
            node: &serde_json::Value,
            defs: &serde_json::Value,
            path: &str,
            stack: &mut Vec<String>,
            out: &mut Vec<String>,
        ) {
            if let Some(r) = node.get("$ref").and_then(|r| r.as_str()) {
                let name = r.trim_start_matches("#/$defs/").to_string();
                if stack.contains(&name) {
                    return;
                }
                let target = defs.get(&name).expect("dangling $ref in profile schema");
                stack.push(name);
                walk(target, defs, path, stack, out);
                stack.pop();
                return;
            }
            for alt in ["anyOf", "oneOf", "allOf"] {
                for a in node
                    .get(alt)
                    .and_then(|a| a.as_array())
                    .into_iter()
                    .flatten()
                {
                    walk(a, defs, path, stack, out);
                }
            }
            let is_array = match node.get("type") {
                Some(serde_json::Value::String(t)) => t == "array",
                Some(serde_json::Value::Array(ts)) => ts.iter().any(|t| t == "array"),
                _ => false,
            };
            if is_array {
                if !out.iter().any(|k| k == path) {
                    out.push(path.to_string());
                }
                return;
            }
            let join = |k: &str| {
                if path.is_empty() {
                    k.to_string()
                } else {
                    format!("{path}.{k}")
                }
            };
            if let Some(props) = node.get("properties").and_then(|p| p.as_object()) {
                for (k, v) in props {
                    walk(v, defs, &join(k), stack, out);
                }
            }
            if let Some(ap) = node.get("additionalProperties").filter(|a| a.is_object()) {
                walk(ap, defs, &join("*"), stack, out);
            }
        }
        let defs = schema.get("$defs").cloned().unwrap_or_default();
        let mut out = Vec::new();
        walk(schema, &defs, "", &mut Vec::new(), &mut out);
        out
    }

    /// Array keys of the profile schema that are not path-deny sources,
    /// each class with the reason. Exhaustive: a key missing from both this
    /// table and `profile_deny_sources` fails the guard.
    const PROFILE_ARRAY_KEYS_NOT_PATH_DENIES: &[(&str, &[&str])] = &[
        (
            "agent key injection services (not a path deny)",
            &["agent.inject_on"],
        ),
        (
            "grants (allow lists)",
            &[
                "filesystem.allow",
                "filesystem.allow_file",
                "filesystem.read",
                "filesystem.read_file",
                "filesystem.write",
                "filesystem.write_file",
                "policy.add_allow_read",
                "policy.add_allow_readwrite",
                "policy.add_allow_write",
            ],
        ),
        (
            "deny relaxations, not deny sources",
            &[
                "filesystem.bypass_protection",
                "policy.bypass_protection",
                "policy.override_deny",
                "policy.exclude_groups",
            ],
        ),
        (
            "group names, resolved through policy.json groups",
            &["security.groups"],
        ),
        (
            "commands, not paths",
            &[
                "command_args",
                "commands.allow",
                "commands.deny",
                "security.allowed_commands",
            ],
        ),
        (
            "network hosts, ports, proxies and credentials",
            &[
                "network.allow_domain",
                "network.allow_port",
                "network.allow_proxy",
                "network.credentials",
                "network.custom_credentials.*.auth.client_assertion.audience",
                "network.custom_credentials.*.capture.request_nonce_fields",
                "network.custom_credentials.*.capture.response_fields",
                "network.custom_credentials.*.endpoint_rules",
                "network.custom_credentials.*.spiffe.audience",
                "network.deny_domain",
                "network.external_proxy_bypass",
                "network.listen_port",
                "network.listen_port_range",
                "network.no_proxy",
                "network.open_port",
                "network.open_port_range",
                "network.port_allow",
                "network.proxy_allow",
                "network.proxy_credentials",
                "network.upstream_bypass",
                "open_urls.allow_origins",
            ],
        ),
        (
            "Windows IPC object grants",
            &[
                "capabilities.aipc.event",
                "capabilities.aipc.job_object",
                "capabilities.aipc.mutex",
                "capabilities.aipc.pipe",
                "capabilities.aipc.socket",
            ],
        ),
        (
            "rollback/undo snapshot exclusions and save prompts, not access control",
            &[
                "rollback.exclude_globs",
                "rollback.exclude_patterns",
                "undo.exclude_globs",
                "undo.exclude_patterns",
                "filesystem.suppress_save_prompt",
            ],
        ),
        (
            "credential and secret conditions",
            &["env_credentials.*.when", "secrets.*.when"],
        ),
        (
            "diagnostics output",
            &[
                "diagnostics.redaction.extra_env_vars",
                "diagnostics.suppress_system_services",
            ],
        ),
        ("profile composition", &["extends", "packs"]),
        (
            "raw Seatbelt rules (macOS escape valve, not a path-deny list)",
            &["unsafe_macos_seatbelt_rules"],
        ),
        (
            "Windows interpreter launch rules",
            &["windows_interpreters"],
        ),
    ];

    /// Schema array keys that are neither wired path-deny sources nor
    /// classified in [`PROFILE_ARRAY_KEYS_NOT_PATH_DENIES`].
    fn unclassified_profile_array_keys(keys: &[String]) -> Vec<String> {
        let wired: Vec<&str> = profile_deny_sources(&Profile::default())
            .iter()
            .map(|(key, _)| *key)
            .collect();
        keys.iter()
            .filter(|k| {
                !wired.contains(&k.as_str())
                    && !PROFILE_ARRAY_KEYS_NOT_PATH_DENIES
                        .iter()
                        .any(|(_, ks)| ks.contains(&k.as_str()))
            })
            .cloned()
            .collect()
    }

    /// R3 CR-05 / R4 IN-01 class guard: every array-valued key in the
    /// profile JSON schema is either a path-deny source wired through
    /// `profile_deny_sources` or explicitly classified as not a path deny.
    /// Walking the schema (not a serialized `Profile::default()`) also
    /// reaches keys under nullable sections and behind
    /// `skip_serializing_if`, and judging every array key (not only names
    /// containing "deny") catches a deny list named e.g. `never_grant`.
    #[test]
    fn profile_schema_deny_keys_are_all_classified() {
        let schema: serde_json::Value =
            serde_json::from_str(crate::config::embedded::embedded_profile_schema())
                .expect("parse profile schema");
        let keys = schema_array_keys(&schema);
        assert!(
            keys.len() >= 50,
            "schema walk found too few array keys: {keys:?}"
        );
        let missing = unclassified_profile_array_keys(&keys);
        assert!(
            missing.is_empty(),
            "profile schema array key(s) {missing:?} are neither wired through \
             profile_deny_sources nor classified in PROFILE_ARRAY_KEYS_NOT_PATH_DENIES \
             (R3 CR-05 / R4 IN-01)"
        );
        for (key, _) in profile_deny_sources(&Profile::default()) {
            assert!(
                keys.iter().any(|k| k == key),
                "{key} not in schema: {keys:?}"
            );
        }
        for (class, ks) in PROFILE_ARRAY_KEYS_NOT_PATH_DENIES {
            for k in *ks {
                assert!(
                    keys.iter().any(|s| s == k),
                    "stale classification {k:?} ({class}): not in schema"
                );
            }
        }
    }

    /// R4 IN-01: the guard reaches the classes the serialized-default guard
    /// missed. A deny list without "deny" in its name, in a nullable `$ref`
    /// section, is reported as unclassified.
    #[test]
    fn profile_schema_guard_flags_unnamed_deny_in_nullable_section() {
        let schema = serde_json::json!({
            "$defs": {
                "Fs": {
                    "type": "object",
                    "properties": { "never_grant": { "type": "array" } }
                }
            },
            "type": "object",
            "properties": {
                "filesystem": {
                    "anyOf": [ { "$ref": "#/$defs/Fs" }, { "type": "null" } ]
                }
            }
        });
        let keys = schema_array_keys(&schema);
        assert_eq!(keys, vec!["filesystem.never_grant".to_string()]);
        assert_eq!(
            unclassified_profile_array_keys(&keys),
            vec!["filesystem.never_grant".to_string()]
        );
    }

    /// A profile that denies `$WORKDIR/.ssh` must not be silently neutralised
    /// when the caller adds the workdir as an allow path *after* `from_profile`
    /// returns (which is what `--allow-cwd` does in `prepare_sandbox`). The
    /// fix exposes `PreparedCaps::deny_paths` so the caller can re-run
    /// `validate_deny_overlaps` against the full set of grants and fail closed
    /// on Linux.
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    #[test]
    fn test_prepared_caps_deny_paths_catch_post_profile_cwd_overlap() {
        let dir = tempdir().expect("tmpdir");
        let workdir = dir.path().join("project");
        let denied = workdir.join(".ssh");
        std::fs::create_dir_all(&denied).expect("mkdir denied child");

        // Exclude `system_write_linux` (default group) — it grants write to
        // `/tmp`, which the test's tempdir lives under. Without the exclusion
        // the *initial* validate_deny_overlaps inside from_profile fires on
        // that group's `/tmp` allow vs our deny under `/tmp/.../.ssh`, before
        // we ever get to exercise the post-CWD validation that is the actual
        // subject of this regression.
        let profile_path = dir.path().join("post-cwd-deny.json");
        let profile_json = serde_json::json!({
            "meta": { "name": "post-cwd-deny" },
            "policy": {
                "exclude_groups": ["system_write_linux"],
                "add_deny_access": [denied.display().to_string()]
            }
        });
        std::fs::write(&profile_path, profile_json.to_string()).expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        with_env_lock(|| {
            // from_profile succeeds because CWD is not yet present in caps.
            let prepared = CapabilitySet::from_profile(&profile, &workdir, &sandbox_args())
                .expect("profile builds (no CWD allow yet)");

            assert!(
                prepared
                    .deny_paths
                    .iter()
                    .any(|p| nono::paths_eq(p, &denied.canonicalize().expect("canon denied"))),
                "PreparedCaps::deny_paths must include profile add_deny_access entries; \
                 got {:?}",
                prepared.deny_paths,
            );

            // Simulate the --allow-cwd grant added by prepare_sandbox.
            let mut caps = prepared.caps;
            let cwd_canonical = workdir.canonicalize().expect("canonicalize workdir");
            let cap = nono::FsCapability::new_dir(cwd_canonical, AccessMode::ReadWrite)
                .expect("build cwd cap");
            caps.add_fs(cap);

            // Re-validating against the same deny set must now reject the
            // configuration: Landlock cannot enforce a deny under an allow.
            let err = crate::policy::validate_deny_overlaps(
                &crate::deny_model::DenySet::from_parts(
                    prepared.deny_paths.clone(),
                    prepared.glob_roots.clone(),
                ),
                &caps,
            )
            .expect_err("post-CWD validation must fail on linux");
            let expected = if cfg!(windows) {
                "not enforceable on Windows"
            } else {
                "Landlock deny-overlap"
            };
            assert!(
                err.to_string().contains(expected),
                "unexpected error: {err}"
            );
        });
    }

    /// D-22: an explicit profile file grant equal to a deny path must survive
    /// `remove_exact_file_caps_for_paths` (which runs BEFORE the overlap check
    /// inside `finalize_caps`) and be refused, not silently dropped.
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    #[test]
    fn exact_file_grant_equal_to_deny_refuses_through_finalize_caps() {
        let dir = tempdir().expect("tmpdir");
        let workdir = dir.path().join("project");
        std::fs::create_dir_all(&workdir).expect("mkdir workdir");
        let token = workdir.join("token.txt");
        std::fs::write(&token, b"x").expect("write token");

        let profile_path = dir.path().join("exact-equal.json");
        let profile_json = serde_json::json!({
            "meta": { "name": "exact-equal" },
            "filesystem": { "read_file": [token.display().to_string()] },
            "policy": {
                "exclude_groups": ["system_write_linux"],
                "add_deny_access": [token.display().to_string()]
            }
        });
        std::fs::write(&profile_path, profile_json.to_string()).expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        with_env_lock(|| {
            let Err(err) = CapabilitySet::from_profile(&profile, &workdir, &sandbox_args()) else {
                panic!("explicit grant equal to a deny must be refused, not dropped");
            };
            assert!(
                err.to_string().contains("token.txt"),
                "refusal must name the path: {err}"
            );
        });
    }

    /// D-03 class test: every launch-path construction site is enumerated by
    /// PATTERN across the whole `src/` tree (never one function located by
    /// name), so a new site in any file changes a count and fails here.
    ///
    /// The typestate makes the compiler reject a `LaunchPlan` built from bare
    /// caps; this test pins the human-visible side: who may construct a plan,
    /// who may call the preparation entry points, who may apply a sandbox, and
    /// that the two named exemptions (`nono why`, the hook wrapper) stay
    /// exemptions. The daemon route (`launch_agent(`) is pinned in `EXEMPT_DAEMON` plus the mint-binding rows.
    #[test]
    fn launch_paths_route_through_deny_check() {
        use crate::cfg_test_regions::scan_production;
        use std::collections::BTreeMap;

        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("read_dir") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }

        // Production lines (comments and cfg(test) regions removed) per file.
        let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        walk(&src_root, &mut files);
        assert!(
            files.len() > 50,
            "scan found too few files: {}",
            files.len()
        );
        let mut production: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for f in files {
            let rel = f
                .strip_prefix(&src_root)
                .expect("prefix")
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            let text = std::fs::read_to_string(&f).expect("read source");
            let scan = scan_production(&text);
            // A file the scanner cannot split cleanly (comment openers inside
            // string fixtures, e.g. glob literals) is taken as RAW lines:
            // conservative, a launch-site pattern anywhere in it still counts
            // and fails the table instead of vanishing from the gate.
            if scan.unterminated_block_comment.is_some() || !scan.unclosed_regions.is_empty() {
                production.insert(rel, text.lines().map(str::to_string).collect());
                continue;
            }
            // The non-vacuity check requires a test region; files without one
            // are scanned whole, so there is nothing to leak.
            if text.contains("#[cfg(test)]") {
                scan.assert_split_is_correct(&rel);
            }
            production.insert(rel, scan.lines.into_iter().map(|(_, l)| l).collect());
        }

        // Count production lines matching `pred`, per file.
        let hits = |pred: &dyn Fn(&str) -> bool| -> BTreeMap<String, usize> {
            production
                .iter()
                .filter_map(|(file, lines)| {
                    let n = lines.iter().filter(|l| pred(l)).count();
                    (n > 0).then(|| (file.clone(), n))
                })
                .collect()
        };
        let expect = |got: BTreeMap<String, usize>, want: &[(&str, usize)], what: &str| {
            let want: BTreeMap<String, usize> =
                want.iter().map(|(f, n)| ((*f).to_string(), *n)).collect();
            assert_eq!(
                got, want,
                "{what}: the set of sites changed; route the new site through ValidatedCaps \
                 (or justify an exemption) and update this table"
            );
        };

        // Rows are anchored on pieces so this file's own literals cannot match.
        let launch_plan = ["Launch", "Plan {"].concat();
        let prepare = ["prepare_", "sandbox"].concat();
        let mint = ["enforce_deny_", "within_allow("].concat();
        let apply = ["Sandbox::", "apply"].concat();

        // 1. Who constructs a LaunchPlan (run = launch_runtime; shell/wrap = command_runtime).
        expect(
            hits(&|l| {
                l.contains(launch_plan.as_str())
                    && !l.contains("struct ")
                    && !l.trim_start().starts_with("let ")
            }),
            &[("command_runtime.rs", 2), ("launch_runtime.rs", 1)],
            "LaunchPlan construction",
        );
        // Every construction takes its caps from the prepared (validated) sandbox.
        expect(
            hits(&|l| l.trim() == "caps: prepared.caps,"),
            &[("command_runtime.rs", 2), ("launch_runtime.rs", 1)],
            "LaunchPlan caps origin",
        );

        // 2. Who calls the preparation entry points (the only mint sites).
        expect(
            hits(&|l| {
                (l.contains(&format!("{prepare}("))
                    || l.contains(&format!("{prepare}_with_context(")))
                    && !l.contains("fn ")
            }),
            &[
                ("command_runtime.rs", 5),
                ("launch_runtime.rs", 1),
                ("sandbox_prepare.rs", 1),
            ],
            "prepare_sandbox callers",
        );

        // 3. The typestate is minted exactly twice (manifest + CLI branch), both in sandbox_prepare.
        expect(
            hits(&|l| l.contains(mint.as_str()) && !l.contains("fn ")),
            &[
                ("agent_daemon/mod.rs", 1),
                ("sandbox_prepare.rs", 2),
                ("validated_caps.rs", 1),
            ],
            "mint sites",
        );
        // (Only sandbox_prepare.rs is counted: a PreparedSandbox built elsewhere
        // would need a ValidatedCaps, which only the two mint sites can produce.)
        assert_eq!(
            production["sandbox_prepare.rs"]
                .iter()
                .filter(|l| {
                    l.contains("PreparedSandbox {")
                        && !l.contains("struct ")
                        && !l.contains("impl ")
                        && !l.contains("fn ")
                })
                .count(),
            2,
            "PreparedSandbox construction sites in sandbox_prepare.rs"
        );

        // 4. Who applies a sandbox: the shared pre-fork step and the exec strategies.
        expect(
            hits(&|l| l.contains(apply.as_str())),
            &[("exec_strategy.rs", 2), ("execution_runtime.rs", 2)],
            "Sandbox::apply sites",
        );

        // 5. Named exemptions.
        // `nono why` is query-only: it builds caps but never launches.
        let why = &production["why_runtime.rs"];
        assert!(
            !why.iter().any(|l| l.contains(launch_plan.as_str())
                || l.contains("execute_sandboxed(")
                || l.contains(apply.as_str())),
            "why_runtime.rs is a query-only exemption and must not launch"
        );
        // The hook wrapper spawns a SEPARATE `nono run` process (which runs the
        // full prepare path above) and builds no plan of its own.
        let hook = &production["claude_code_hook.rs"];
        assert!(
            hook.iter()
                .any(|l| l.contains("{nono_exe} run --profile") || l.contains(" run --profile ")),
            "claude_code_hook.rs must wrap tool calls via a `nono run` subprocess"
        );
        assert!(
            !hook.iter().any(|l| l.contains(launch_plan.as_str())
                || l.contains(prepare.as_str())
                || l.contains(apply.as_str())),
            "claude_code_hook.rs must not prepare or apply a sandbox itself"
        );
        // Daemon route (plan 08/09 owns it): named so a new launch_agent site fails here.
        const EXEMPT_DAEMON: &[(&str, usize)] = &[("agent_daemon/control_loop.rs", 1)];
        let launch_agent = ["launch_", "agent("].concat();
        expect(
            hits(&|l| l.contains(launch_agent.as_str()) && !l.contains("fn ")),
            EXEMPT_DAEMON,
            "daemon launch_agent callers (plan 08/09)",
        );
        // Phase 126 plan 08: the daemon route is no longer an unchecked exemption.
        // `launch_agent` only accepts ValidatedCaps, so the daemon's single mint
        // site (agent_daemon/mod.rs, counted above) is the only way to launch.
        let validated_param = ["caps: crate::validated_caps::", "ValidatedCaps,"].concat();
        assert!(
            production["agent_daemon/launch.rs"]
                .iter()
                .any(|l| l.trim() == validated_param),
            "launch_agent must take ValidatedCaps"
        );
        // Plan 09 (D-03): the daemon control loop passes the result of
        // `build_daemon_capability_set` (the mint) to `launch_agent(`, and no
        // other production file calls `launch_agent(` (counted above). Find
        // the call's argument block and bind `caps` back to the mint.
        let mint_call = ["build_daemon_", "capability_set("].concat();
        let ctl = &production["agent_daemon/control_loop.rs"];
        let mint_idx: Vec<usize> = ctl
            .iter()
            .enumerate()
            .filter(|(_, l)| l.contains(mint_call.as_str()) && l.contains("let caps"))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            mint_idx.len(),
            1,
            "control_loop must bind `caps` from build_daemon_capability_set exactly once"
        );
        let call_idx = ctl
            .iter()
            .position(|l| l.contains(launch_agent.as_str()))
            .expect("launch_agent call in control_loop");
        assert!(
            mint_idx[0] < call_idx,
            "the mint must precede the launch_agent call"
        );
        let args_block = &ctl[call_idx + 1..(call_idx + 8).min(ctl.len())];
        assert!(
            args_block.iter().any(|l| l.trim() == "caps,"),
            "launch_agent must receive the minted `caps` binding"
        );
        assert!(
            !ctl.iter()
                .any(|l| l.contains("CapabilitySet::new()")
                    || l.contains("CapabilitySet::default()")),
            "control_loop must not construct a bare CapabilitySet"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_from_profile_policy_add_deny_access_participates_in_overlap_validation() {
        let dir = tempdir().expect("tmpdir");
        let allowed = dir.path().join("allowed");
        let denied = allowed.join("child");
        std::fs::create_dir_all(&denied).expect("mkdir denied child");

        let profile_path = dir.path().join("policy-deny.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "policy-deny" }},
                    "policy": {{
                        "add_allow_readwrite": ["{}"],
                        "add_deny_access": ["{}"]
                    }}
                }}"#,
                allowed.display(),
                denied.display()
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let err = from_profile_locked(&profile, workdir.path(), &args)
            .expect_err("profile deny overlap should fail on linux");
        assert!(
            err.to_string().contains("Landlock deny-overlap"),
            "unexpected error: {err}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_from_profile_policy_add_deny_access_tracks_symlink_target_for_overlap_validation() {
        let dir = tempdir().expect("tmpdir");
        let target_dir = dir.path().join("target");
        let denied_target = target_dir.join("child");
        std::fs::create_dir_all(&denied_target).expect("mkdir denied target");

        let symlink_dir = dir.path().join("symlinked");
        std::os::unix::fs::symlink(&denied_target, &symlink_dir).expect("create symlink");

        let profile_path = dir.path().join("policy-deny-symlink.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "policy-deny-symlink" }},
                    "policy": {{
                        "add_allow_readwrite": ["{}"],
                        "add_deny_access": ["{}"]
                    }}
                }}"#,
                target_dir.display(),
                symlink_dir.display()
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let err = from_profile_locked(&profile, workdir.path(), &args)
            .expect_err("symlinked deny overlap should fail on linux");
        assert!(
            err.to_string().contains("Landlock deny-overlap"),
            "unexpected error: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_from_profile_policy_add_deny_access_removes_symlinked_file_grant() {
        let dir = tempdir().expect("tmpdir");
        let target = dir.path().join("real_gitconfig");
        std::fs::write(&target, "[user]\n").expect("write target");
        let target_canonical = target.canonicalize().expect("canonicalize target");
        let link = dir.path().join(".gitconfig");
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");

        let profile_path = dir.path().join("policy-deny-file-symlink.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "policy-deny-file-symlink" }},
                    "filesystem": {{
                        "read_file": ["{}"]
                    }},
                    "policy": {{
                        "exclude_groups": ["system_read_linux", "system_write_linux"],
                        "add_deny_access": ["{}"]
                    }}
                }}"#,
                target.display(),
                link.display()
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        assert!(
            !caps
                .fs_capabilities()
                .iter()
                .any(|cap| cap.is_file && cap.resolved == target_canonical),
            "deny patch should remove the inherited file grant for the symlink target"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_from_profile_policy_add_deny_access_respects_override_deny_for_symlinked_file() {
        let dir = tempdir().expect("tmpdir");
        let target = dir.path().join("real_gitconfig");
        std::fs::write(&target, "[user]\n").expect("write target");
        let target_canonical = target.canonicalize().expect("canonicalize target");
        let link = dir.path().join(".gitconfig");
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");

        let profile_path = dir.path().join("policy-deny-file-symlink-override.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "policy-deny-file-symlink-override" }},
                    "filesystem": {{
                        "read_file": ["{}"]
                    }},
                    "policy": {{
                        "exclude_groups": ["system_read_linux", "system_write_linux"],
                        "add_deny_access": ["{}"]
                    }}
                }}"#,
                target.display(),
                link.display()
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let mut args = sandbox_args();
        args.bypass_protection = vec![target.clone()];

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        assert!(
            caps.fs_capabilities()
                .iter()
                .any(|cap| cap.is_file && cap.resolved == target_canonical),
            "override should preserve the inherited file grant for the denied symlink target"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_from_profile_policy_override_deny_via_symlink_path() {
        let dir = tempdir().expect("tmpdir");
        let target = dir.path().join("real_gitconfig");
        std::fs::write(&target, "[user]\n").expect("write target");
        let target_canonical = target.canonicalize().expect("canonicalize target");
        let link = dir.path().join(".gitconfig");
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");

        // Override via the symlink path (not the canonical target)
        let profile_path = dir.path().join("override-deny-symlink.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "override-deny-symlink" }},
                    "filesystem": {{
                        "read_file": ["{target}"]
                    }},
                    "policy": {{
                        "add_deny_access": ["{link}"],
                        "bypass_protection": ["{link}"]
                    }}
                }}"#,
                target = target.display(),
                link = link.display()
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        assert!(
            caps.fs_capabilities()
                .iter()
                .any(|cap| cap.is_file && cap.resolved == target_canonical),
            "override via symlink path should preserve the file grant for the canonical target"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_from_profile_workdir_deny_env_extends_claude_code() {
        let workdir = tempdir().expect("workdir");
        std::fs::write(workdir.path().join(".env"), "SECRET=test").expect("write .env");

        let profile_path = workdir.path().join("deny-env.json");
        std::fs::write(
            &profile_path,
            r#"{
                "extends": "claude-code",
                "meta": { "name": "claude-code-deny-env" },
                "policy": {
                    "add_deny_access": ["$WORKDIR/.env"]
                }
            }"#,
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let args = sandbox_args();
        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        let rules = caps.platform_rules().join("\n");
        // On macOS, tempdir is under /var/folders which is a symlink to /private/var/folders.
        // The deny rule must use the canonical path so it matches the kernel-resolved path
        // that Seatbelt sees at runtime.
        let env_path = workdir.path().join(".env");
        let env_canonical = env_path.canonicalize().expect("canonicalize .env");

        // Check: does the deny rule use the canonical path?
        let has_canonical_deny = rules.contains(&format!(
            "deny file-read-data (literal \"{}\")",
            env_canonical.display()
        ));
        // Check: does the deny rule use the original (possibly non-canonical) path?
        let has_original_deny = rules.contains(&format!(
            "deny file-read-data (literal \"{}\")",
            env_path.display()
        ));

        // The deny must cover the canonical path, otherwise Seatbelt won't enforce it
        assert!(
            has_canonical_deny,
            "deny rule must use canonical path {}.\n\
             Has original path deny: {}\n\
             Original path: {}\n\
             Canonical path: {}\n\
             All platform rules:\n{}",
            env_canonical.display(),
            has_original_deny,
            env_path.display(),
            env_canonical.display(),
            rules
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_from_profile_policy_add_deny_access_emits_seatbelt_rules() {
        let dir = tempdir().expect("tmpdir");
        let denied = dir.path().join("denied");
        std::fs::create_dir_all(&denied).expect("mkdir denied");

        let profile_path = dir.path().join("policy-deny-macos.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "policy-deny-macos" }},
                    "policy": {{
                        "add_deny_access": ["{}"]
                    }}
                }}"#,
                denied.display()
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        let rules = caps.platform_rules().join("\n");
        assert!(
            rules.contains("deny file-read-data"),
            "expected macOS deny read rule, got:\n{}",
            rules
        );
        assert!(
            rules.contains("deny file-write*"),
            "expected macOS deny write rule, got:\n{}",
            rules
        );
    }

    #[test]
    fn test_from_profile_policy_override_deny_punches_through_deny_group() {
        let dir = tempdir().expect("tmpdir");
        let denied = dir.path().join("denied_dir");
        std::fs::create_dir_all(&denied).expect("mkdir denied");

        let profile_path = dir.path().join("override-deny-profile.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "override-deny-test" }},
                    "policy": {{
                        "add_allow_readwrite": [{path}],
                        "add_deny_access": [{path}],
                        "bypass_protection": [{path}]
                    }}
                }}"#,
                path = json_string(&denied),
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        // The allow should survive because bypass_protection punches through the deny
        let canonical = denied.canonicalize().expect("canonicalize");
        assert!(
            caps.fs_capabilities()
                .iter()
                .any(|cap| !cap.is_file && cap.resolved == canonical),
            "bypass_protection should preserve the directory grant despite deny group"
        );
    }

    #[test]
    fn test_from_profile_policy_override_deny_requires_matching_grant() {
        // Override path is under temp dir which is covered by system groups,
        // but the grant check requires user-intent sources (User/Profile),
        // so group coverage is not sufficient.
        let dir = tempdir().expect("tmpdir");
        let denied = dir.path().join("denied_no_grant");
        std::fs::create_dir_all(&denied).expect("mkdir denied");

        let profile_path = dir.path().join("override-deny-no-grant.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "override-deny-no-grant" }},
                    "policy": {{
                        "add_deny_access": [{path}],
                        "bypass_protection": [{path}]
                    }}
                }}"#,
                path = json_string(&denied),
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let err = from_profile_locked(&profile, workdir.path(), &args)
            .expect_err("bypass_protection without user-intent grant should fail");
        assert!(
            err.to_string().contains("no matching grant"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_profile_override_deny_requires_matching_grant() {
        // Upstream 5c301e8d adds this test at the same call-site as the
        // fork's existing test_from_profile_policy_override_deny_requires_matching_grant.
        // Both exercise the same fail-closed path; this one is preserved AS-IS
        // for upstream-provenance traceability (D-19) but routed through the
        // json_string helper so the JSON literal escapes Windows path separators.
        let dir = tempdir().expect("tmpdir");
        let denied = dir.path().join("denied_no_grant");
        std::fs::create_dir_all(&denied).expect("mkdir denied");

        let profile_path = dir.path().join("override-deny-no-grant.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "override-deny-no-grant" }},
                    "policy": {{
                        "add_deny_access": [{path}],
                        "bypass_protection": [{path}]
                    }}
                }}"#,
                path = json_string(&denied),
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let err = from_profile_locked(&profile, workdir.path(), &args)
            .expect_err("profile bypass_protection without grant should fail");
        assert!(
            err.to_string().contains("no matching grant"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_from_profile_with_groups() {
        let profile = crate::profile::load_profile("claude-code")
            .expect("Failed to load claude-code profile");

        let workdir = tempdir().expect("Failed to create temp dir");
        let args = sandbox_args();

        let (mut caps, needs_unlink_overrides) =
            from_profile_locked(&profile, workdir.path(), &args).expect("Failed to build");

        // Simulate what main.rs does: apply unlink overrides after all paths finalized
        if needs_unlink_overrides {
            policy::apply_unlink_overrides(&mut caps);
        }

        // Groups should have populated filesystem capabilities
        assert!(caps.has_fs());

        if cfg!(target_os = "macos") {
            // On macOS: deny groups generate Seatbelt platform rules
            assert!(!caps.platform_rules().is_empty());

            let rules = caps.platform_rules().join("\n");
            assert!(rules.contains("deny file-read-data"));
            assert!(rules.contains("deny file-write*"));

            // Unlink protection should be present
            assert!(rules.contains("deny file-write-unlink"));

            // Unlink overrides must exist for writable paths (including ~/.claude from
            // the profile [filesystem] section, which is added AFTER group resolution).
            assert!(
                rules.contains("allow file-write-unlink"),
                "Expected unlink overrides for writable paths, got:\n{}",
                rules
            );
        }
        // On Linux: deny/unlink rules are not generated (Landlock has no deny semantics),
        // but deny_paths are collected for overlap validation.

        // Dangerous commands should be blocked (cross-platform)
        assert!(caps.blocked_commands().contains(&"rm".to_string()));
        assert!(caps.blocked_commands().contains(&"dd".to_string()));
    }

    #[test]
    fn test_cli_allow_upgrades_profile_read_path() {
        // Regression test: a profile sets a path as read-only, and --allow on
        // the CLI should upgrade it to ReadWrite. Previously, path_covered()
        // in add_cli_overrides() silently dropped the CLI entry because it
        // only checked path containment, not access mode.
        let dir = tempdir().expect("tmpdir");
        let target = dir.path().join("readonly_dir");
        std::fs::create_dir(&target).expect("create target dir");

        let profile_path = dir.path().join("test-profile.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "test-upgrade" }},
                    "filesystem": {{ "read": [{path}] }}
                }}"#,
                path = json_string(&target),
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = SandboxArgs {
            allow: vec![target.clone()],
            ..sandbox_args()
        };

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        let canonical = target.canonicalize().expect("canonicalize target");
        let cap = caps
            .fs_capabilities()
            .iter()
            .find(|c| c.resolved == canonical)
            .expect("target path should be in capabilities");

        assert_eq!(
            cap.access,
            AccessMode::ReadWrite,
            "CLI --allow should upgrade profile read-only path to ReadWrite, got {:?}",
            cap.access,
        );
    }

    #[test]
    fn test_cli_write_merges_with_profile_read_path() {
        // Same regression but with --write instead of --allow.
        // Profile read + CLI write should merge to ReadWrite.
        let dir = tempdir().expect("tmpdir");
        let target = dir.path().join("readonly_dir");
        std::fs::create_dir(&target).expect("create target dir");

        let profile_path = dir.path().join("test-profile.json");
        std::fs::write(
            &profile_path,
            format!(
                r#"{{
                    "meta": {{ "name": "test-merge" }},
                    "filesystem": {{ "read": [{path}] }}
                }}"#,
                path = json_string(&target),
            ),
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = SandboxArgs {
            write: vec![target.clone()],
            ..sandbox_args()
        };

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        let canonical = target.canonicalize().expect("canonicalize target");
        let cap = caps
            .fs_capabilities()
            .iter()
            .find(|c| c.resolved == canonical)
            .expect("target path should be in capabilities");

        assert_eq!(
            cap.access,
            AccessMode::ReadWrite,
            "CLI --write + profile read should merge to ReadWrite, got {:?}",
            cap.access,
        );
    }

    #[test]
    fn test_from_profile_allow_net_overrides_proxy_mode() {
        let profile = crate::profile::load_profile("claude-code")
            .expect("Failed to load claude-code profile");
        let workdir = tempdir().expect("workdir");
        let args = SandboxArgs {
            allow_net: true,
            ..sandbox_args()
        };

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        assert_eq!(*caps.network_mode(), nono::NetworkMode::AllowAll);
    }

    #[test]
    fn test_from_profile_allow_net_overrides_blocked_network() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("blocked.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "blocked" },
                "filesystem": { "allow": ["/tmp"] },
                "network": { "block": true }
            }"#,
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = SandboxArgs {
            allow_net: true,
            ..sandbox_args()
        };

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        assert_eq!(*caps.network_mode(), nono::NetworkMode::AllowAll);
    }

    #[test]
    fn test_from_profile_process_info_mode_same_sandbox() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("pim-test.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "pim-test" },
                "filesystem": { "allow": ["/tmp"] },
                "security": { "process_info_mode": "allow_same_sandbox" }
            }"#,
        )
        .expect("write profile");
        let workdir = tempdir().expect("tmpdir");
        let args = sandbox_args();
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");
        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");
        assert_eq!(
            caps.process_info_mode(),
            nono::ProcessInfoMode::AllowSameSandbox,
            "profile process_info_mode should propagate to CapabilitySet"
        );
    }

    #[test]
    fn test_from_profile_ipc_mode_full() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("ipc-test.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "ipc-test" },
                "filesystem": { "allow": ["/tmp"] },
                "security": { "ipc_mode": "full" }
            }"#,
        )
        .expect("write profile");
        let workdir = tempdir().expect("tmpdir");
        let args = sandbox_args();
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");
        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");
        assert_eq!(
            caps.ipc_mode(),
            nono::IpcMode::Full,
            "profile ipc_mode should propagate to CapabilitySet"
        );
    }

    #[test]
    fn test_from_profile_ipc_mode_shared_memory_only() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("ipc-test-shm.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "ipc-test-shm" },
                "filesystem": { "allow": ["/tmp"] },
                "security": { "ipc_mode": "shared_memory_only" }
            }"#,
        )
        .expect("write profile");
        let workdir = tempdir().expect("tmpdir");
        let args = sandbox_args();
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");
        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");
        assert_eq!(
            caps.ipc_mode(),
            nono::IpcMode::SharedMemoryOnly,
            "profile ipc_mode: shared_memory_only should propagate to CapabilitySet"
        );
    }

    #[test]
    fn test_from_profile_ipc_mode_default() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("ipc-test-default.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "ipc-test-default" },
                "filesystem": { "allow": ["/tmp"] },
                "security": {}
            }"#,
        )
        .expect("write profile");
        let workdir = tempdir().expect("tmpdir");
        let args = sandbox_args();
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");
        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");
        assert_eq!(
            caps.ipc_mode(),
            nono::IpcMode::SharedMemoryOnly,
            "absent profile ipc_mode should default to SharedMemoryOnly"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_regex_escape_path_dots() {
        assert_eq!(
            crate::policy::escape_seatbelt_regex_path("/Users/me/.claude.json").expect("escape"),
            "/Users/me/\\.claude\\.json"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn test_from_args_allow_connect_port_populates_tcp_connect_ports() {
        let args = SandboxArgs {
            allow_connect_port: vec![443, 80, 5432],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("build caps");
        assert_eq!(caps.tcp_connect_ports(), &[443, 80, 5432]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_from_args_allow_connect_port_errors_on_macos() {
        let args = SandboxArgs {
            allow_connect_port: vec![443],
            ..sandbox_args()
        };
        let err = from_args_locked(&args).expect_err("should fail on macOS");
        assert!(
            err.to_string().contains("not supported on macOS"),
            "unexpected error: {err}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn test_from_profile_connect_port_populates_tcp_connect_ports() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("connect-port-profile.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "connect-port-profile" },
                "network": { "connect_port": [443, 5432] }
            }"#,
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");
        assert_eq!(caps.tcp_connect_ports(), &[443, 5432]);
    }

    #[test]
    fn test_from_profile_open_port_range_populates_localhost_port_ranges() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("open-port-range-profile.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "open-port-range-profile" },
                "network": { "open_port_range": [[3000, 3010]] }
            }"#,
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");
        assert_eq!(caps.localhost_port_ranges(), &[(3000, 3010)]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_from_profile_connect_port_errors_on_macos() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("connect-port-profile.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "connect-port-profile" },
                "network": { "connect_port": [443] }
            }"#,
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let err =
            from_profile_locked(&profile, workdir.path(), &args).expect_err("should fail on macOS");
        assert!(
            err.to_string().contains("not supported on macOS"),
            "unexpected error: {err}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn test_cli_allow_connect_port_overrides_profile_connect_port() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("connect-port-override.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "connect-port-override" },
                "network": { "connect_port": [443] }
            }"#,
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = SandboxArgs {
            allow_connect_port: vec![5432],
            ..sandbox_args()
        };

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");
        // Both profile and CLI ports should be present
        let ports = caps.tcp_connect_ports();
        assert!(ports.contains(&443), "profile port 443 should be present");
        assert!(ports.contains(&5432), "CLI port 5432 should be present");
    }

    #[test]
    fn test_from_profile_allow_domain_does_not_open_raw_tcp_ports() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("allow-domain-no-raw-ports.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "allow-domain-no-raw-ports" },
                "filesystem": { "allow": ["/tmp"] },
                "network": {
                    "allow_domain": [
                        "api.example.com",
                        "nats.example.com",
                        "postgres.example.com"
                    ]
                }
            }"#,
        )
        .expect("write profile");
        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");

        let workdir = tempdir().expect("workdir");
        let args = sandbox_args();

        let (caps, _) = from_profile_locked(&profile, workdir.path(), &args).expect("build caps");

        assert!(
            caps.tcp_connect_ports().is_empty(),
            "allow_domain should not grant direct TCP ports in proxy mode, got: {:?}",
            caps.tcp_connect_ports()
        );
    }

    /// Phase 122 NETH-03 (D-12): a `host:port` allow_domain entry is fatal at
    /// profile load; it is no longer warned about and stripped.
    #[test]
    fn test_profile_allow_domain_host_port_is_rejected_at_load() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("allow-domain-host-port.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "allow-domain-host-port" },
                "filesystem": { "allow": ["/tmp"] },
                "network": { "allow_domain": ["nats.example.com:4222"] }
            }"#,
        )
        .expect("write profile");
        let err = crate::profile::load_profile_from_path(&profile_path)
            .expect_err("host:port allow_domain must be fatal");
        assert!(err.to_string().contains("nats.example.com:4222"), "{err}");
    }

    #[test]
    fn test_from_args_allow_proxy_does_not_open_raw_tcp_ports() {
        let args = SandboxArgs {
            allow_proxy: vec![
                "api.example.com".to_string(),
                "nats.example.com:4222".to_string(),
            ],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("build caps");

        assert!(
            caps.tcp_connect_ports().is_empty(),
            "allow-domain should not grant direct TCP ports in proxy mode, got: {:?}",
            caps.tcp_connect_ports()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_regex_escape_path_no_metacharacters() {
        assert_eq!(
            crate::policy::escape_seatbelt_regex_path("/usr/local/bin").expect("escape"),
            "/usr/local/bin"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_regex_escape_path_special_chars() {
        assert_eq!(
            crate::policy::escape_seatbelt_regex_path("/path/with+parens(1)[2]").expect("escape"),
            "/path/with\\+parens\\(1\\)\\[2\\]"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_atomic_write_rule_adds_regex_for_writable_file() {
        let tmp = tempdir().expect("tempdir");
        let file_path = tmp.path().join("test.json");
        std::fs::write(&file_path, "{}").expect("write");
        let cap = FsCapability::new_file(&file_path, AccessMode::ReadWrite).expect("cap");
        let mut caps = CapabilitySet::new();
        add_atomic_write_rule(&mut caps, &cap).expect("add rule");
        let rules = caps.platform_rules().join("\n");
        assert!(
            rules.contains("file-write*"),
            "should contain file-write rule"
        );
        assert!(
            rules.contains("file-read-metadata"),
            "should grant metadata read for the temp file, got: {}",
            rules
        );
        assert!(
            rules.contains(r"\.tmp\.[0-9]+\.[0-9a-f]+"),
            "should contain temp file pattern, got: {}",
            rules
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_atomic_write_rule_skips_readonly_file() {
        let tmp = tempdir().expect("tempdir");
        let file_path = tmp.path().join("readonly.json");
        std::fs::write(&file_path, "{}").expect("write");
        let cap = FsCapability::new_file(&file_path, AccessMode::Read).expect("cap");
        let mut caps = CapabilitySet::new();
        add_atomic_write_rule(&mut caps, &cap).expect("add rule");
        assert!(
            caps.platform_rules().is_empty(),
            "read-only file should not get atomic write rule"
        );
    }

    #[test]
    fn atomic_write_rule_sites_are_all_wired() {
        let full = include_str!("capability_ext.rs");
        let prod = full
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("production slice");
        let calls = prod.matches("add_atomic_write_rule(").count();
        let defs = prod.matches("fn add_atomic_write_rule(").count();
        // 2 profile sites + 4 CLI sites (allow_file, write_file in from_args
        // and in add_cli_overrides).
        assert_eq!(defs, 2, "one definition per cfg variant");
        assert!(
            calls - defs >= 6,
            "expected >= 6 call sites, found {}",
            calls - defs
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cli_file_grant_sites_register_atomic_write_rule() {
        let tmp = tempdir().expect("tempdir");
        let rw = tmp.path().join("rw.json");
        let wo = tmp.path().join("wo.json");
        std::fs::write(&rw, "{}").expect("write");
        std::fs::write(&wo, "{}").expect("write");
        let args = SandboxArgs {
            allow_file: vec![rw.clone()],
            write_file: vec![wo.clone()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("from_args");
        let rules = caps.platform_rules().join("\n");
        assert!(
            rules.contains("rw[.]json") || rules.contains("rw\\.json"),
            "{rules}"
        );
        assert!(
            rules.contains("wo[.]json") || rules.contains("wo\\.json"),
            "{rules}"
        );

        let mut caps2 = CapabilitySet::new();
        add_cli_overrides(&mut caps2, &args, false).expect("overrides");
        let rules2 = caps2.platform_rules().join("\n");
        assert!(rules2.contains("rw\\.json"), "{rules2}");
        assert!(rules2.contains("wo\\.json"), "{rules2}");
    }

    // --- --allow-unix-socket* flag tests (issue #685 / #696) -----------------

    #[test]
    fn test_allow_unix_socket_adds_cap_and_implied_read_fs_grant() {
        let dir = tempdir().expect("tempdir");
        let sock = dir.path().join("a.sock");
        std::fs::write(&sock, b"").expect("create socket stub");

        let args = SandboxArgs {
            allow_unix_socket: vec![sock.clone()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("from_args");

        // One UnixSocketCapability with mode=Connect.
        let socks = caps.unix_socket_capabilities();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::Connect);
        assert!(!socks[0].is_directory());

        // Exactly one implied FsCapability at Read.
        let fs_matches: Vec<_> = caps
            .fs_capabilities()
            .iter()
            .filter(|c| c.is_file && c.resolved == sock.canonicalize().expect("canonicalize sock"))
            .collect();
        assert_eq!(fs_matches.len(), 1);
        assert_eq!(fs_matches[0].access, AccessMode::Read);
    }

    #[test]
    #[cfg(unix)]
    fn test_allow_unix_socket_bind_rejects_dangling_symlink() {
        // A dangling symlink is not a typical "future socket file" — bind(2)
        // follows the link and creates at the target, which is usually not
        // what the operator intended. Must reject loudly.
        let dir = tempdir().expect("tempdir");
        let link = dir.path().join("dangling.sock");
        let missing_target = dir.path().join("does-not-exist");
        std::os::unix::fs::symlink(&missing_target, &link).expect("create dangling symlink");

        let args = SandboxArgs {
            allow_unix_socket_bind: vec![link],
            ..sandbox_args()
        };

        let err = from_args_locked(&args)
            .expect_err("dangling symlink must be rejected by the bind guard");
        assert!(
            format!("{err}").contains("dangling symlink"),
            "error message should mention dangling symlink"
        );
    }

    #[test]
    fn test_allow_unix_socket_missing_skips_both_socket_and_fs_grants() {
        // On macOS, try_new_file's handle_missing_file_capability can
        // manufacture an exact-file FsCapability even when the path
        // doesn't exist. The unix-socket branch must NOT register that
        // fs grant when the socket grant itself was skipped — otherwise
        // the user gets a filesystem permission for a path they can't
        // `connect()` to anyway.
        let dir = tempdir().expect("tempdir");
        let missing = dir.path().join("never-exists.sock");

        let args = SandboxArgs {
            allow_unix_socket: vec![missing.clone()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("from_args");

        assert!(
            caps.unix_socket_capabilities().is_empty(),
            "no unix-socket grant for missing path"
        );
        assert!(
            !caps
                .fs_capabilities()
                .iter()
                .any(|c| c.original == missing || c.resolved == missing),
            "no implied fs grant when the socket grant was skipped"
        );
    }

    #[test]
    fn test_allow_unix_socket_bind_accepts_nonexistent_path_and_widens_fs_to_parent() {
        // The normal bind(2) workflow: grant is registered before the
        // socket file exists. The UnixSocketCapability is added
        // (ConnectBind, file-scoped, canonical parent + filename), and
        // the implied fs grant widens to ReadWrite on the parent
        // directory since the kernel needs write on the parent to
        // create the new inode.
        let dir = tempdir().expect("tempdir");
        let pending = dir.path().join("future.sock");
        assert!(!pending.exists(), "test precondition: path must not exist");

        let args = SandboxArgs {
            allow_unix_socket_bind: vec![pending.clone()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("from_args");

        let socks = caps.unix_socket_capabilities();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::ConnectBind);
        assert!(!socks[0].is_directory());

        // Implied fs grant should cover the parent dir with ReadWrite.
        let canonical_parent = dir.path().canonicalize().expect("canonicalize dir");
        let parent_grant = caps
            .fs_capabilities()
            .iter()
            .find(|c| !c.is_file && c.resolved == canonical_parent)
            .expect("implied parent-dir fs grant missing");
        assert_eq!(parent_grant.access, AccessMode::ReadWrite);
    }

    #[test]
    fn test_allow_unix_socket_bind_existing_grants_readwrite_fs() {
        let dir = tempdir().expect("tempdir");
        let sock = dir.path().join("b.sock");
        std::fs::write(&sock, b"").expect("create socket stub");

        let args = SandboxArgs {
            allow_unix_socket_bind: vec![sock.clone()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("from_args");

        let socks = caps.unix_socket_capabilities();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::ConnectBind);

        let fs_match = caps
            .fs_capabilities()
            .iter()
            .find(|c| c.is_file && c.resolved == sock.canonicalize().expect("canonicalize sock"))
            .expect("implied fs cap not found");
        assert_eq!(fs_match.access, AccessMode::ReadWrite);
    }

    #[test]
    fn test_allow_unix_socket_dir_bind_directory_grants_readwrite_fs() {
        // The tsx case (#685): runtime-generated socket filenames inside a
        // known directory.
        let dir = tempdir().expect("tempdir");

        let args = SandboxArgs {
            allow_unix_socket_dir_bind: vec![dir.path().to_path_buf()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("from_args");

        let socks = caps.unix_socket_capabilities();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::ConnectBind);
        assert!(socks[0].is_directory());
        assert_eq!(socks[0].scope, SocketScope::DirChildren);

        let fs_match = caps
            .fs_capabilities()
            .iter()
            .find(|c| {
                !c.is_file && c.resolved == dir.path().canonicalize().expect("canonicalize dir")
            })
            .expect("implied fs dir cap not found");
        assert_eq!(fs_match.access, AccessMode::ReadWrite);
    }

    #[test]
    fn test_allow_unix_socket_dir_implies_read_fs_grant() {
        let dir = tempdir().expect("tempdir");

        let args = SandboxArgs {
            allow_unix_socket_dir: vec![dir.path().to_path_buf()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("from_args");

        let socks = caps.unix_socket_capabilities();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::Connect);
        assert!(socks[0].is_directory());
        assert_eq!(socks[0].scope, SocketScope::DirChildren);

        let fs_match = caps
            .fs_capabilities()
            .iter()
            .find(|c| {
                !c.is_file && c.resolved == dir.path().canonicalize().expect("canonicalize dir")
            })
            .expect("implied fs dir cap not found");
        assert_eq!(fs_match.access, AccessMode::Read);
    }

    #[test]
    fn test_allow_unix_socket_subtree_implies_read_fs_grant() {
        let dir = tempdir().expect("tempdir");

        let args = SandboxArgs {
            allow_unix_socket_subtree: vec![dir.path().to_path_buf()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("from_args");

        let socks = caps.unix_socket_capabilities();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::Connect);
        assert_eq!(socks[0].scope, SocketScope::DirSubtree);

        let fs_match = caps
            .fs_capabilities()
            .iter()
            .find(|c| {
                !c.is_file && c.resolved == dir.path().canonicalize().expect("canonicalize dir")
            })
            .expect("implied fs dir cap not found");
        assert_eq!(fs_match.access, AccessMode::Read);
    }

    #[test]
    fn test_allow_unix_socket_subtree_bind_implies_readwrite_fs_grant() {
        let dir = tempdir().expect("tempdir");

        let args = SandboxArgs {
            allow_unix_socket_subtree_bind: vec![dir.path().to_path_buf()],
            ..sandbox_args()
        };

        let (caps, _) = from_args_locked(&args).expect("from_args");

        let socks = caps.unix_socket_capabilities();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::ConnectBind);
        assert_eq!(socks[0].scope, SocketScope::DirSubtree);

        let fs_match = caps
            .fs_capabilities()
            .iter()
            .find(|c| {
                !c.is_file && c.resolved == dir.path().canonicalize().expect("canonicalize dir")
            })
            .expect("implied fs dir cap not found");
        assert_eq!(fs_match.access, AccessMode::ReadWrite);
    }

    /// Build a minimal profile JSON with a single filesystem field set,
    /// then parse it into a [`crate::profile::Profile`].
    fn profile_with_fs_field(field: &str, value: &str) -> crate::profile::Profile {
        // On Windows, path separators are backslashes which must be escaped
        // in JSON strings.
        let escaped = value.replace('\\', "\\\\");
        let json = format!(
            r#"{{
                "meta": {{ "name": "test-unix-socket" }},
                "security": {{ "groups": [] }},
                "filesystem": {{ "{field}": ["{escaped}"] }}
            }}"#
        );
        serde_json::from_str(&json).expect("parse profile")
    }

    #[test]
    fn test_profile_unix_socket_field_connect_file() {
        let dir = tempdir().expect("tempdir");
        let sock = dir.path().join("a.sock");
        std::fs::write(&sock, b"").expect("create socket stub");
        let profile = profile_with_fs_field("unix_socket", &sock.display().to_string());

        let (caps, _) =
            from_profile_locked(&profile, dir.path(), &sandbox_args()).expect("from_profile");

        let socks: Vec<_> = caps
            .unix_socket_capabilities()
            .iter()
            .filter(|c| c.source == CapabilitySource::Profile)
            .collect();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::Connect);
        assert!(!socks[0].is_directory());
    }

    #[test]
    fn test_profile_unix_socket_field_connect_bind_file() {
        let dir = tempdir().expect("tempdir");
        let sock = dir.path().join("b.sock");
        std::fs::write(&sock, b"").expect("create socket stub");
        let profile = profile_with_fs_field("unix_socket_bind", &sock.display().to_string());

        let (caps, _) =
            from_profile_locked(&profile, dir.path(), &sandbox_args()).expect("from_profile");

        let socks: Vec<_> = caps
            .unix_socket_capabilities()
            .iter()
            .filter(|c| c.source == CapabilitySource::Profile)
            .collect();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::ConnectBind);
        assert!(!socks[0].is_directory());
    }

    #[test]
    fn test_profile_unix_socket_field_connect_dir() {
        let dir = tempdir().expect("tempdir");
        let profile = profile_with_fs_field("unix_socket_dir", &dir.path().display().to_string());

        let (caps, _) =
            from_profile_locked(&profile, dir.path(), &sandbox_args()).expect("from_profile");

        let socks: Vec<_> = caps
            .unix_socket_capabilities()
            .iter()
            .filter(|c| c.source == CapabilitySource::Profile)
            .collect();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::Connect);
        assert!(socks[0].is_directory());
    }

    #[test]
    fn test_profile_unix_socket_field_connect_bind_dir() {
        // The tsx (#685) case, expressed via profile JSON.
        let dir = tempdir().expect("tempdir");
        let profile =
            profile_with_fs_field("unix_socket_dir_bind", &dir.path().display().to_string());

        let (caps, _) =
            from_profile_locked(&profile, dir.path(), &sandbox_args()).expect("from_profile");

        let socks: Vec<_> = caps
            .unix_socket_capabilities()
            .iter()
            .filter(|c| c.source == CapabilitySource::Profile)
            .collect();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::ConnectBind);
        assert!(socks[0].is_directory());
        assert_eq!(socks[0].scope, SocketScope::DirChildren);
    }

    #[test]
    fn test_profile_unix_socket_field_connect_subtree() {
        let dir = tempdir().expect("tempdir");
        let profile =
            profile_with_fs_field("unix_socket_subtree", &dir.path().display().to_string());

        let (caps, _) =
            from_profile_locked(&profile, dir.path(), &sandbox_args()).expect("from_profile");

        let socks: Vec<_> = caps
            .unix_socket_capabilities()
            .iter()
            .filter(|c| c.source == CapabilitySource::Profile)
            .collect();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::Connect);
        assert_eq!(socks[0].scope, SocketScope::DirSubtree);
    }

    #[test]
    fn test_profile_unix_socket_field_connect_bind_subtree() {
        let dir = tempdir().expect("tempdir");
        let profile = profile_with_fs_field(
            "unix_socket_subtree_bind",
            &dir.path().display().to_string(),
        );

        let (caps, _) =
            from_profile_locked(&profile, dir.path(), &sandbox_args()).expect("from_profile");

        let socks: Vec<_> = caps
            .unix_socket_capabilities()
            .iter()
            .filter(|c| c.source == CapabilitySource::Profile)
            .collect();
        assert_eq!(socks.len(), 1);
        assert_eq!(socks[0].mode, UnixSocketMode::ConnectBind);
        assert_eq!(socks[0].scope, SocketScope::DirSubtree);
    }

    // PROF-02 end-to-end proofs (Phase 110 Plan 02 Task 3): both ported
    // verbatim from upstream (2cbaa9a0 / d4927f95), proving $VAR and
    // @git:* both resolve through the real `CapabilitySet::from_profile`
    // path at the 8 wired fs.* call sites.

    #[test]
    fn test_profile_fs_allow_expands_env_var() {
        let dir = tempdir().expect("tempdir");
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let _env = crate::test_env::EnvVarGuard::set_all(&[(
            "_TEST_CAPS_ALLOW_DIR",
            dir.path().to_str().expect("utf-8 path"),
        )]);
        let profile = profile_with_fs_field("allow", "$_TEST_CAPS_ALLOW_DIR");
        // Call from_profile directly — we already hold ENV_LOCK; from_profile_locked
        // would try to acquire it again, deadlocking on the non-reentrant mutex.
        let PreparedCaps { caps, .. } =
            CapabilitySet::from_profile(&profile, dir.path(), &sandbox_args())
                .expect("from_profile");
        let fs_matches: Vec<_> = caps
            .fs_capabilities()
            .iter()
            .filter(|c| {
                c.source == CapabilitySource::Profile
                    && c.resolved == dir.path().canonicalize().expect("canonicalize")
            })
            .collect();
        assert_eq!(
            fs_matches.len(),
            1,
            "$VAR in fs.allow should expand to the real path"
        );
        assert_eq!(fs_matches[0].access, AccessMode::ReadWrite);
    }

    // @git:* dynamic-token expansion is Unix-only by design (D-01): on
    // non-Unix targets, `expand_dynamic_tokens` is the no-op passthrough
    // fallback (see the cfg-gated fn near the top of this file), so this
    // token would resolve as a literal, non-existent relative path rather
    // than the main repo's `.git` dir. Gate the test to match the feature's
    // actual platform scope.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn test_from_profile_filesystem_allow_expands_git_dynamic_token() {
        let tmp = tempfile::TempDir::new_in(
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        )
        .expect("tmpdir");
        let main_repo = tmp.path().join("main");
        std::fs::create_dir_all(&main_repo).expect("create main");

        // git init + initial commit so worktree add works
        let main_repo_str = main_repo.to_str().expect("main_repo utf8");
        std::process::Command::new("git")
            .args(["init", main_repo_str])
            .output()
            .expect("git init");
        std::process::Command::new("git")
            .args([
                "-C",
                main_repo_str,
                "-c",
                "user.email=test@test.com",
                "-c",
                "user.name=Test",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ])
            .output()
            .expect("git commit");

        // git worktree add
        let wt = tmp.path().join("linked");
        let wt_str = wt.to_str().expect("wt utf8");
        std::process::Command::new("git")
            .args(["-C", main_repo_str, "worktree", "add", wt_str, "HEAD"])
            .output()
            .expect("git worktree add");

        // Build a profile with @git:common-dir in filesystem.allow.
        // In a linked worktree, @git:common-dir resolves to the absolute path of the
        // main repo's .git directory — verifying that dynamic tokens are expanded in
        // the top-level filesystem grant, not just in per-command sandboxes.
        let profile_dir = tmp.path().join("profile");
        std::fs::create_dir_all(&profile_dir).expect("create profile dir");
        let profile_path = profile_dir.join("test.json");
        std::fs::write(
            &profile_path,
            r#"{"meta":{"name":"test"},"filesystem":{"allow":["@git:common-dir"]}}"#,
        )
        .expect("write profile");

        let profile = crate::profile::load_profile_from_path(&profile_path).expect("load profile");
        let args = sandbox_args();

        // from_profile receives &wt as workdir; @git:common-dir resolves via that
        // path, not the process cwd — this is the scenario upstream flagged.
        let (caps, _) = CapabilitySet::from_profile(&profile, &wt, &args)
            .map(
                |PreparedCaps {
                     caps,
                     needs_unlink_overrides,
                     ..
                 }| (caps, needs_unlink_overrides),
            )
            .expect("from_profile should succeed");

        let expected_git_dir = main_repo
            .join(".git")
            .canonicalize()
            .expect("canonicalize .git");
        assert!(
            caps.fs_capabilities().iter().any(|c| {
                !c.is_file
                    && c.access == nono::AccessMode::ReadWrite
                    && c.resolved == expected_git_dir
            }),
            "@git:common-dir in filesystem.allow should grant ReadWrite on the main .git dir {:?}; \
             caps = {:?}",
            expected_git_dir,
            caps.fs_capabilities()
                .iter()
                .map(|c| (&c.resolved, c.access))
                .collect::<Vec<_>>()
        );
    }

    // ---- UNIXP-02: write-scope snapshot threaded through from_profile -------
    //
    // These use a real `git` with GIT_CONFIG_GLOBAL pointing at a fixture, and
    // are Unix-only like the feature (the non-Unix arm is a pass-through).

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    struct GitScopeFixture {
        root: tempfile::TempDir,
        cfg_dir: PathBuf,
        cfg: PathBuf,
        hooks: PathBuf,
        workdir: PathBuf,
    }

    /// `root/{cfg/gitconfig, hooks, work}`; the git config sets
    /// `core.hooksPath` to `root/hooks`.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn dt_fixture() -> GitScopeFixture {
        let root = dt_tempdir();
        let cfg_dir = root.path().join("cfg");
        let hooks = root.path().join("hooks");
        let workdir = root.path().join("work");
        for d in [&cfg_dir, &hooks, &workdir] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        let cfg = cfg_dir.join("gitconfig");
        std::fs::write(&cfg, format!("[core]\n\thooksPath = {}\n", hooks.display()))
            .expect("write gitconfig");
        GitScopeFixture {
            root,
            cfg_dir,
            cfg,
            hooks,
            workdir,
        }
    }

    /// A tempdir that is NOT under the system temp dir: Linux group policy grants
    /// `/tmp` write access, which would (correctly) make every fixture config
    /// file agent-writable and defeat the keep/drop distinction under test.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn dt_tempdir() -> tempfile::TempDir {
        tempfile::TempDir::new_in(
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        )
        .expect("tempdir under cwd")
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn dt_profile(root: &Path, filesystem: &str, policy: &str) -> crate::profile::Profile {
        let path = root.join("profile.json");
        std::fs::write(
            &path,
            format!(r#"{{"meta":{{"name":"dt"}},"filesystem":{filesystem},"policy":{policy}}}"#),
        )
        .expect("write profile");
        crate::profile::load_profile_from_path(&path).expect("load profile")
    }

    /// Build caps with git's only config file set to `cfg`. Holds the env lock
    /// itself (the helper above is non-reentrant) and restores the variables.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn dt_build(
        profile: &crate::profile::Profile,
        workdir: &Path,
        cfg: &Path,
        args: &SandboxArgs,
    ) -> Result<PreparedCaps> {
        let _lock = crate::test_env::lock_env();
        let _seam = crate::dynamic_tokens::test_seam::GitGlobalGuard::set(cfg);
        CapabilitySet::from_profile(profile, workdir, args)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn dt_has_cap(caps: &CapabilitySet, path: &Path) -> bool {
        let canonical = path.canonicalize().expect("canonicalize");
        caps.fs_capabilities()
            .iter()
            .any(|c| c.resolved == canonical)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn dynamic_token_hooks_path_dropped_when_origin_writable() {
        let fx = dt_fixture();
        let profile = dt_profile(
            fx.root.path(),
            &format!(
                r#"{{"write":[{}],"read":["@git:hooks-path"]}}"#,
                json_string(&fx.cfg_dir)
            ),
            "{}",
        );
        let prepared =
            dt_build(&profile, &fx.workdir, &fx.cfg, &sandbox_args()).expect("from_profile");
        assert!(
            !dt_has_cap(&prepared.caps, &fx.hooks),
            "hooksPath from an agent-writable config must not become a grant: {:?}",
            prepared.caps.fs_capabilities()
        );
        assert!(
            dt_has_cap(&prepared.caps, &fx.cfg_dir),
            "the explicit write grant itself must remain"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn dynamic_token_hooks_path_kept_when_origin_not_writable() {
        let fx = dt_fixture();
        let profile = dt_profile(fx.root.path(), r#"{"read":["@git:hooks-path"]}"#, "{}");
        let prepared =
            dt_build(&profile, &fx.workdir, &fx.cfg, &sandbox_args()).expect("from_profile");
        assert!(
            dt_has_cap(&prepared.caps, &fx.hooks),
            "hooksPath from a non-writable config must be granted: {:?}",
            prepared.caps.fs_capabilities()
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn dynamic_token_snapshot_independent_of_list_order() {
        let fx = dt_fixture();
        let cfg_dir = json_string(&fx.cfg_dir);
        let cfg = json_string(&fx.cfg);
        // (filesystem, policy, CLI write grant). The token is processed both
        // before and after the list that makes the origin writable.
        let cases: Vec<(String, &str, Vec<PathBuf>)> = vec![
            (
                format!(r#"{{"allow":["@git:hooks-path"],"write":[{cfg_dir}]}}"#),
                "{}",
                vec![],
            ),
            (
                format!(r#"{{"read":["@git:hooks-path"],"allow_file":[{cfg}]}}"#),
                "{}",
                vec![],
            ),
            (
                format!(r#"{{"allow":["@git:hooks-path"],"write_file":[{cfg}]}}"#),
                "{}",
                vec![],
            ),
            (
                r#"{"read":["@git:hooks-path"]}"#.to_string(),
                "{}",
                vec![fx.cfg_dir.clone()],
            ),
            (
                r#"{"read":["@git:hooks-path"]}"#.to_string(),
                // placeholder replaced below (needs the path)
                "POLICY_ADD_ALLOW_WRITE",
                vec![],
            ),
        ];
        for (i, (filesystem, policy, cli_write)) in cases.iter().enumerate() {
            let policy = if *policy == "POLICY_ADD_ALLOW_WRITE" {
                format!(r#"{{"add_allow_write":[{cfg_dir}]}}"#)
            } else {
                policy.to_string()
            };
            let profile = dt_profile(fx.root.path(), filesystem, &policy);
            let args = SandboxArgs {
                write: cli_write.clone(),
                ..sandbox_args()
            };
            let prepared = dt_build(&profile, &fx.workdir, &fx.cfg, &args).expect("from_profile");
            assert!(
                !dt_has_cap(&prepared.caps, &fx.hooks),
                "case {i}: hooksPath leaked into grants: {:?}",
                prepared.caps.fs_capabilities()
            );
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn dynamic_token_toplevel_parent_in_write_list_hides_config_origin() {
        let root = dt_tempdir();
        let other = dt_tempdir();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir repo");
        let init = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .arg(&repo)
            .status()
            .expect("git init");
        assert!(init.success(), "git init failed");
        // The config sits in the PARENT of the repo, which is what
        // `@git:toplevel-parent` makes writable.
        let cfg = root.path().join("gitconfig");
        std::fs::write(
            &cfg,
            format!("[core]\n\thooksPath = {}\n", other.path().display()),
        )
        .expect("write gitconfig");
        let profile_dir = tempdir().expect("profile tempdir");

        let hidden = dt_profile(
            profile_dir.path(),
            r#"{"write":["@git:toplevel-parent"],"read":["@git:hooks-path"]}"#,
            "{}",
        );
        let prepared = dt_build(&hidden, &repo, &cfg, &sandbox_args()).expect("from_profile");
        assert!(
            !dt_has_cap(&prepared.caps, other.path()),
            "token-derived write root must hide the config origin: {:?}",
            prepared.caps.fs_capabilities()
        );

        // Control: without the token-derived write grant the value is kept.
        let control = dt_profile(profile_dir.path(), r#"{"read":["@git:hooks-path"]}"#, "{}");
        let prepared = dt_build(&control, &repo, &cfg, &sandbox_args()).expect("from_profile");
        assert!(
            dt_has_cap(&prepared.caps, other.path()),
            "control: hooksPath must be granted when the origin is not writable: {:?}",
            prepared.caps.fs_capabilities()
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn dynamic_token_deny_list_keeps_dropped_value() {
        let fx = dt_fixture();
        let profile = dt_profile(
            fx.root.path(),
            &format!(r#"{{"write":[{}]}}"#, json_string(&fx.cfg_dir)),
            r#"{"add_deny_access":["@git:hooks-path"]}"#,
        );
        let prepared =
            dt_build(&profile, &fx.workdir, &fx.cfg, &sandbox_args()).expect("from_profile");
        let hooks = fx.hooks.canonicalize().expect("canonicalize");
        assert!(
            prepared
                .deny_paths
                .iter()
                .any(|p| p == &fx.hooks || p == &hooks),
            "a value dropped from a grant list must still be denied: {:?}",
            prepared.deny_paths
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn dynamic_token_bypass_list_drops_value() {
        let fx = dt_fixture();
        let deny_literal = format!(r#"{{"add_deny_access":[{}]}}"#, json_string(&fx.hooks));
        let bypass = r#""bypass_protection":["@git:hooks-path"]"#;
        let policy = deny_literal.replacen('}', &format!(",{bypass}}}"), 1);

        // Control: with a non-writable origin the bypass value is applied. It
        // targets a denied path with no user-intent grant, which
        // `apply_deny_overrides` rejects, proving the value reached it.
        let control = dt_profile(fx.root.path(), "{}", &policy);
        let result = dt_build(&control, &fx.workdir, &fx.cfg, &sandbox_args());
        assert!(
            result.is_err(),
            "control: a kept bypass for a denied, ungranted path must be rejected"
        );

        // With the origin writable the value is dropped: no override runs, so
        // the build succeeds and the deny is still in force.
        let dropped = dt_profile(
            fx.root.path(),
            &format!(r#"{{"write":[{}]}}"#, json_string(&fx.cfg_dir)),
            &policy,
        );
        let prepared = dt_build(&dropped, &fx.workdir, &fx.cfg, &sandbox_args())
            .expect("a dropped bypass value must not be applied");
        let hooks = fx.hooks.canonicalize().expect("canonicalize");
        assert!(
            prepared
                .deny_paths
                .iter()
                .any(|p| p == &fx.hooks || p == &hooks),
            "deny must remain when the bypass value is dropped: {:?}",
            prepared.deny_paths
        );
    }

    // ---- plan 126.1-36 (R3-B-CR-01): environment-sourced templates ----

    const R3_UNIT_VAR: &str = "NONO_R3_UNIT_SENTINEL";
    const R3_UNIT_VALUE: &str = "r3-unit-sentinel-value-0123456789abcdef";

    #[test]
    fn profile_path_display_template_when_env_sourced() {
        let expanded = Path::new("C:\\v\\a");
        // A non-built-in token: the template, never the expanded value.
        for template in [
            "$NONO_X/a",
            "$home/a",
            "$HOMEX/a",
            "${HOME}/a",
            "%USERPROFILE%/a",
            "$1/a",
        ] {
            assert_eq!(profile_path_display(template, expanded), template);
        }
        // Built-in only (and plain) templates keep the expanded path.
        for template in ["$WORKDIR/a", "$HOME/a", "~/a", "plain/a", "$TMPDIR/$UID"] {
            assert_eq!(
                profile_path_display(template, expanded),
                expanded.display().to_string(),
                "{template}"
            );
        }
    }

    #[test]
    fn shield_env_template_hides_the_expanded_path_only_for_env_templates() {
        let leaky = || -> Result<()> {
            Err(NonoError::ConfigParse(format!(
                "path {R3_UNIT_VALUE} is protected"
            )))
        };
        let err = shield_env_template("$NONO_X/a", leaky())
            .expect_err("error stays an error")
            .to_string();
        assert!(!err.contains(R3_UNIT_VALUE), "{err}");
        assert!(err.contains("$NONO_X/a"), "names the template: {err}");
        // A built-in-only template keeps the original, more specific error.
        let err = shield_env_template("$WORKDIR/a", leaky())
            .expect_err("error stays an error")
            .to_string();
        assert!(err.contains(R3_UNIT_VALUE), "{err}");
        // Ok passes through untouched.
        assert!(shield_env_template("$NONO_X/a", Ok(7)).is_ok());
    }

    #[test]
    fn expand_profile_path_agent_refuses_without_lookup() {
        let _lock = crate::test_env::lock_env();
        let _env = crate::test_env::EnvVarGuard::set_all(&[(R3_UNIT_VAR, R3_UNIT_VALUE)]);
        let workdir = tempdir().expect("tempdir");
        let template = format!("${R3_UNIT_VAR}/x");

        let err = expand_profile_path(&template, workdir.path(), true)
            .expect_err("an agent profile must not expand a non-built-in token")
            .to_string();
        assert!(!err.contains(R3_UNIT_VALUE), "value in error: {err}");
        assert!(!err.contains(R3_UNIT_VAR), "name in error: {err}");

        // The same token for a non-agent profile still expands (unchanged).
        let ok = expand_profile_path(&template, workdir.path(), false).expect("non-agent expands");
        assert!(ok.to_string_lossy().contains(R3_UNIT_VALUE));

        // Built-in tokens work for an agent profile.
        let ok = expand_profile_path("$WORKDIR/x", workdir.path(), true).expect("builtin");
        assert!(ok.starts_with(workdir.path()));
    }

    #[test]
    fn from_profile_agent_env_template_refused_even_without_parse_rule() {
        let _lock = crate::test_env::lock_env();
        let _env = crate::test_env::EnvVarGuard::set_all(&[(R3_UNIT_VAR, R3_UNIT_VALUE)]);
        let dir = tempdir().expect("tempdir");
        // Built by the typed deserializer, which does NOT run the parse-time
        // self-contained rule: this is the "rule bypassed" case.
        let json = format!(
            r#"{{
                "meta": {{ "name": "r3-unit" }},
                "security": {{ "groups": [] }},
                "agent": {{
                    "agent_id": "liam", "purpose_source": "launch_arg",
                    "key_ttl_seconds": 3600, "inject_on": ["hometown"],
                    "services": {{"gateway": "gateway.example.com", "hometown": "hometown.example.com"}},
                    "user_key": "env://NONO_USER_KEY", "profile_version": 1
                }},
                "filesystem": {{ "read": ["C:\\nono-probe\\${R3_UNIT_VAR}"] }}
            }}"#
        );
        let profile: crate::profile::Profile = serde_json::from_str(&json).expect("typed parse");
        assert!(profile.agent.is_some());
        let Err(err) = CapabilitySet::from_profile(&profile, dir.path(), &sandbox_args()) else {
            panic!("an agent profile with a non-built-in template must fail");
        };
        let err = err.to_string();
        assert!(!err.contains(R3_UNIT_VALUE), "value in error: {err}");
        assert!(!err.contains(R3_UNIT_VAR), "name in error: {err}");
    }
}
