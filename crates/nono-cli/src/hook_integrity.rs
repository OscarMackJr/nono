//! Session-hook script integrity (WR-04).
//!
//! Session hooks run OUTSIDE the sandbox: the before-hook runs before the
//! sandboxed child starts, and the after-hook runs in the unsandboxed
//! supervisor. A hook script that sits in a location the sandboxed agent can
//! write to (the session workdir, which `$WORKDIR/...` hook paths point into,
//! or any other write grant) could therefore be rewritten by the agent into
//! code that nono then runs with host privileges.
//!
//! The policy enforced here:
//!
//! 1. A hook whose script resolves under the session workdir, or under any
//!    path the resolved capability set grants write access to, MUST carry a
//!    pinned `sha256` digest. A missing pin fails closed at profile
//!    preparation, at launch, and again at execution. If nono cannot decide
//!    whether the location is writable, it treats it as writable.
//! 2. A pinned hook is read ONCE, the digest is checked against those bytes,
//!    and exactly those bytes are written to a fresh supervisor-private file
//!    that is then executed. The original path is never re-opened after the
//!    check, so swapping the file after hashing has no effect.
//! 3. A pin is enforced wherever it is present, including on hooks outside
//!    writable paths.
//!
//! Path comparisons are component-wise on canonicalized paths (never string
//! prefix tests). Every directory entry consulted while resolving the script
//! path, including each symlink location in a chain, is checked, so a symlink
//! that lives in a writable directory cannot redirect an unpinned hook.

use crate::{profile, session};
use nono::{AccessMode, CapabilitySet, NonoError, Result};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

/// Upper bound on the size of a pinned hook script that nono will buffer.
const MAX_PINNED_HOOK_BYTES: u64 = 64 * 1024 * 1024;

/// Upper bound on symlink hops followed while resolving a hook path.
const MAX_SYMLINK_HOPS: usize = 40;

/// The set of filesystem roots the sandboxed agent can write to.
///
/// This is the shared "agent-writable path" classifier: it decides both
/// whether a session-hook script must be pinned and whether a value read from
/// a git config file (`@git:*` dynamic tokens) can be trusted. Keeping one
/// predicate means the two decisions cannot drift apart.
#[derive(Debug, Clone, Default)]
pub(crate) struct HookWriteScope {
    roots: Vec<PathBuf>,
}

/// Whether a hook script location requires a pinned digest.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PinRequirement {
    /// The script is outside every writable root.
    NotRequired,
    /// The script (or an entry on its resolution path) is inside this
    /// writable root.
    UnderWritableRoot(PathBuf),
    /// nono could not decide, so the location is treated as writable.
    Undetermined(String),
}

impl HookWriteScope {
    /// Build the scope from the session workdir and every write grant in the
    /// resolved capability set.
    pub(crate) fn from_capabilities(workdir: &Path, caps: &CapabilitySet) -> Self {
        let mut roots = Vec::new();
        push_root(&mut roots, workdir);
        for cap in caps.fs_capabilities() {
            if matches!(cap.access, AccessMode::Write | AccessMode::ReadWrite) {
                push_root(&mut roots, &cap.resolved);
                push_root(&mut roots, &cap.original);
            }
        }
        Self { roots }
    }

    /// Build a scope from explicit roots.
    pub(crate) fn from_roots(roots: &[&Path]) -> Self {
        let mut out = Vec::new();
        for root in roots {
            push_root(&mut out, root);
        }
        Self { roots: out }
    }

    /// Add roots to the scope (canonical form, deduplicated). Returns `true`
    /// when the root set grew, so a caller can iterate to a fixed point.
    pub(crate) fn extend(&mut self, roots: &[PathBuf]) -> bool {
        let before = self.roots.len();
        for root in roots {
            push_root(&mut self.roots, root);
        }
        self.roots.len() > before
    }

    /// The current root set (test inspection only).
    #[cfg(test)]
    pub(crate) fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Decide whether `script` needs a pinned digest.
    pub(crate) fn pin_requirement(&self, script: &Path) -> PinRequirement {
        let trail = match resolution_trail(script) {
            Ok(trail) => trail,
            Err(why) => return PinRequirement::Undetermined(why),
        };
        for entry in &trail {
            if let Some(root) = self.roots.iter().find(|root| path_within(entry, root)) {
                return PinRequirement::UnderWritableRoot(root.clone());
            }
        }
        PinRequirement::NotRequired
    }
}

/// Add a root in canonical form. A path that cannot be canonicalized is
/// still added in lexically normalized form when it is absolute, so an
/// unresolvable grant never silently drops out of the scope.
fn push_root(roots: &mut Vec<PathBuf>, path: &Path) {
    let root = match path.canonicalize() {
        Ok(canonical) => canonical,
        Err(_) if path.is_absolute() => lexical_normalize(path),
        Err(_) => return,
    };
    if !roots.contains(&root) {
        roots.push(root);
    }
}

/// One step of path resolution.
enum Step {
    Parent,
    Name(OsString),
}

/// Split an absolute path into its anchor (prefix + root) and its steps.
fn split_anchor(path: &Path) -> (PathBuf, VecDeque<Step>) {
    let mut anchor = PathBuf::new();
    let mut steps = VecDeque::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => anchor.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => steps.push_back(Step::Parent),
            Component::Normal(name) => steps.push_back(Step::Name(name.to_os_string())),
        }
    }
    (anchor, steps)
}

/// Remove `.` and resolve `..` lexically (no filesystem access).
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn canonicalize_for_trail(path: &Path) -> std::result::Result<PathBuf, String> {
    path.canonicalize()
        .map_err(|e| format!("cannot resolve {}: {e}", path.display()))
}

/// Every directory entry the OS consults to resolve `path`, each expressed as
/// `canonical(parent)/name`, following symlinks hop by hop, plus the final
/// canonical path. Any failure is returned as an error so the caller can
/// treat the location as writable.
fn resolution_trail(path: &Path) -> std::result::Result<Vec<PathBuf>, String> {
    if !path.is_absolute() {
        return Err(format!("{} is not an absolute path", path.display()));
    }
    // Win32 resolves `..` lexically before the path reaches the filesystem.
    #[cfg(windows)]
    let path = &lexical_normalize(path);

    let (anchor, mut steps) = split_anchor(path);
    let mut current = canonicalize_for_trail(&anchor)?;
    let mut trail = Vec::new();
    let mut hops = 0usize;

    while let Some(step) = steps.pop_front() {
        match step {
            Step::Parent => {
                if let Some(parent) = current.parent() {
                    current = parent.to_path_buf();
                }
            }
            Step::Name(name) => {
                let entry = current.join(&name);
                trail.push(entry.clone());
                let metadata = std::fs::symlink_metadata(&entry)
                    .map_err(|e| format!("cannot inspect {}: {e}", entry.display()))?;
                if metadata.file_type().is_symlink() {
                    hops = hops.saturating_add(1);
                    if hops > MAX_SYMLINK_HOPS {
                        return Err(format!(
                            "too many symlink hops resolving {}",
                            path.display()
                        ));
                    }
                    let target = std::fs::read_link(&entry)
                        .map_err(|e| format!("cannot read symlink {}: {e}", entry.display()))?;
                    if target.is_absolute() {
                        let (target_anchor, target_steps) = split_anchor(&target);
                        current = canonicalize_for_trail(&target_anchor)?;
                        prepend_steps(&mut steps, target_steps);
                    } else if target
                        .components()
                        .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
                    {
                        return Err(format!(
                            "symlink {} has a drive-relative target {}",
                            entry.display(),
                            target.display()
                        ));
                    } else {
                        let (_, target_steps) = split_anchor(&target);
                        prepend_steps(&mut steps, target_steps);
                    }
                } else if steps.is_empty() {
                    current = entry;
                } else {
                    // Canonicalizing each intermediate directory resolves
                    // junctions and normalizes case, so later entries are
                    // always `canonical(parent)/name`.
                    current = canonicalize_for_trail(&entry)?;
                }
            }
        }
    }

    trail.push(canonicalize_for_trail(path)?);
    Ok(trail)
}

fn prepend_steps(steps: &mut VecDeque<Step>, front: VecDeque<Step>) {
    for step in front.into_iter().rev() {
        steps.push_front(step);
    }
}

/// Component-wise containment test (`child` is `root` or below it).
#[cfg(not(windows))]
fn path_within(child: &Path, root: &Path) -> bool {
    child.starts_with(root)
}

/// Component-wise, case-insensitive containment test. Verbatim (`\\?\`) and
/// plain drive / UNC prefixes compare equal.
#[cfg(windows)]
fn path_within(child: &Path, root: &Path) -> bool {
    let child = comparable_components(child);
    let root = comparable_components(root);
    child.len() >= root.len() && child.iter().zip(root.iter()).all(|(a, b)| a == b)
}

#[cfg(windows)]
fn comparable_components(path: &Path) -> Vec<String> {
    use std::path::Prefix;
    path.components()
        .filter_map(|component| match component {
            Component::Prefix(prefix) => Some(match prefix.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                    format!("{}:", char::from(d).to_ascii_lowercase())
                }
                Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => format!(
                    r"\\{}\{}",
                    server.to_string_lossy().to_lowercase(),
                    share.to_string_lossy().to_lowercase()
                ),
                _ => prefix.as_os_str().to_string_lossy().to_lowercase(),
            }),
            Component::RootDir => Some(String::from(r"\")),
            Component::CurDir => None,
            Component::ParentDir => Some(String::from("..")),
            Component::Normal(name) => Some(name.to_string_lossy().to_lowercase()),
        })
        .collect()
}

/// True when `pin` is exactly 64 lowercase hex characters.
fn is_valid_pin(pin: &str) -> bool {
    pin.len() == 64 && pin.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest.iter() {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn invalid_pin_error(kind: &str, hook: &profile::SessionHook) -> NonoError {
    NonoError::ConfigParse(format!(
        "session_hooks.{kind}.sha256 for script {} is not a SHA-256 digest: \
         it must be exactly 64 lowercase hex characters",
        hook.script.display()
    ))
}

fn missing_pin_error(
    kind: &str,
    hook: &profile::SessionHook,
    expanded: &Path,
    requirement: &PinRequirement,
) -> NonoError {
    let reason = match requirement {
        PinRequirement::UnderWritableRoot(root) => format!(
            "it is inside {}, which the sandboxed agent can write to",
            root.display()
        ),
        PinRequirement::Undetermined(why) => format!(
            "nono could not determine whether the sandboxed agent can write to it ({why}), \
             so it is treated as writable"
        ),
        PinRequirement::NotRequired => String::from("it requires a pin"),
    };
    NonoError::ConfigParse(format!(
        "session_hooks.{kind} script {} (resolved: {}) must be pinned: {reason}, and session \
         hooks run outside the sandbox (fail-closed). Pin it by adding \
         \"sha256\": \"<64 lowercase hex chars>\" to the session_hooks.{kind} entry. Compute \
         the digest with `sha256sum <script>` (Linux), `shasum -a 256 <script>` (macOS), or \
         `(Get-FileHash -Algorithm SHA256 <script>).Hash.ToLower()` (Windows), and update \
         it whenever the script changes.",
        hook.script.display(),
        expanded.display()
    ))
}

/// Check one hook's pin policy against its expanded script path.
fn check_pin_policy(
    kind: &str,
    hook: &profile::SessionHook,
    expanded: &Path,
    scope: &HookWriteScope,
) -> Result<()> {
    match &hook.sha256 {
        Some(pin) if !is_valid_pin(pin) => Err(invalid_pin_error(kind, hook)),
        Some(_) => Ok(()),
        None => match scope.pin_requirement(expanded) {
            PinRequirement::NotRequired => Ok(()),
            requirement => Err(missing_pin_error(kind, hook, expanded, &requirement)),
        },
    }
}

/// Enforce the pin policy on every configured session hook (profile
/// preparation and launch). `hook_workdir` is the directory `$WORKDIR`
/// expands to at execution time.
pub(crate) fn enforce_hook_pins(
    hooks: &profile::SessionHooks,
    hook_workdir: &Path,
    scope: &HookWriteScope,
) -> Result<()> {
    for (kind, hook) in [("before", &hooks.before), ("after", &hooks.after)] {
        if let Some(hook) = hook {
            let expanded = profile::expand_hook_script_path(&hook.script, hook_workdir)?;
            check_pin_policy(kind, hook, &expanded, scope)?;
        }
    }
    Ok(())
}

/// The script a hook will actually execute.
pub(crate) enum RunnableHookScript {
    /// An unpinned hook outside every writable root: run the validated path.
    Original(PathBuf),
    /// A pinned hook: run the supervisor-private copy of the verified bytes.
    Verified(VerifiedHookScript),
}

impl RunnableHookScript {
    pub(crate) fn path(&self) -> &Path {
        match self {
            RunnableHookScript::Original(path) => path,
            RunnableHookScript::Verified(verified) => &verified.path,
        }
    }
}

/// A supervisor-private copy of verified hook bytes, removed on drop.
pub(crate) struct VerifiedHookScript {
    path: PathBuf,
}

impl Drop for VerifiedHookScript {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Read the script once, bounded by [`MAX_PINNED_HOOK_BYTES`].
fn read_script_once(path: &Path) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path).map_err(|e| {
        NonoError::ConfigParse(format!("Cannot open hook script {}: {e}", path.display()))
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_PINNED_HOOK_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| {
            NonoError::ConfigParse(format!("Cannot read hook script {}: {e}", path.display()))
        })?;
    if bytes.len() as u64 > MAX_PINNED_HOOK_BYTES {
        return Err(NonoError::ConfigParse(format!(
            "Pinned hook script {} exceeds the {MAX_PINNED_HOOK_BYTES}-byte limit",
            path.display()
        )));
    }
    Ok(bytes)
}

/// Write verified bytes to a fresh file in the supervisor-private session
/// directory, keeping the original extension (Windows interpreter selection
/// is by extension; Unix uses the script's own shebang).
fn materialize(
    kind: &str,
    session_id: &str,
    bytes: &[u8],
    original: &Path,
    scope: &HookWriteScope,
) -> Result<VerifiedHookScript> {
    if session_id.is_empty()
        || !session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(NonoError::ConfigParse(format!(
            "Refusing to stage hook script for unsafe session id {session_id:?}"
        )));
    }
    let dir = session::ensure_sessions_dir()?.join(session_id);
    std::fs::create_dir_all(&dir).map_err(|e| {
        NonoError::ConfigParse(format!(
            "Failed to create session directory {}: {e}",
            dir.display()
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| {
            NonoError::ConfigParse(format!(
                "Failed to restrict session directory {}: {e}",
                dir.display()
            ))
        })?;
    }
    match scope.pin_requirement(&dir) {
        PinRequirement::NotRequired => {}
        requirement => {
            return Err(NonoError::ConfigParse(format!(
                "Refusing to stage verified hook script: the session directory {} is not \
                 supervisor-private ({requirement:?})",
                dir.display()
            )));
        }
    }

    let extension = original
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    let path = dir.join(format!(
        "hook-{kind}-{}{extension}",
        session::generate_session_id()
    ));

    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o700);
    }
    let mut file = options.open(&path).map_err(|e| {
        NonoError::ConfigParse(format!(
            "Failed to create verified hook copy {}: {e}",
            path.display()
        ))
    })?;
    let verified = VerifiedHookScript { path };
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| {
            NonoError::ConfigParse(format!(
                "Failed to write verified hook copy {}: {e}",
                verified.path.display()
            ))
        })?;
    // Close the write handle before execution (avoids ETXTBSY on Linux).
    drop(file);
    Ok(verified)
}

/// Resolve the script to execute for one hook run.
///
/// `expanded` is the `$WORKDIR`/`$HOME`-expanded path and `validated` is the
/// canonical path returned by the platform validator. For a pinned hook the
/// validated path is read exactly once; the digest is checked against those
/// bytes and those bytes are what runs. For an unpinned hook the pin policy
/// is re-checked at execution time.
pub(crate) fn prepare_hook_script(
    kind: &str,
    hook: &profile::SessionHook,
    expanded: &Path,
    validated: &Path,
    scope: &HookWriteScope,
    session_id: &str,
) -> Result<RunnableHookScript> {
    check_pin_policy(kind, hook, expanded, scope)?;
    let Some(expected) = hook.sha256.as_deref() else {
        return Ok(RunnableHookScript::Original(validated.to_path_buf()));
    };
    let bytes = read_script_once(validated)?;
    let actual = sha256_hex(&bytes);
    if actual != expected {
        tracing::error!(
            hook = kind,
            script = %validated.display(),
            expected = %expected,
            actual = %actual,
            "session hook sha256 mismatch; refusing to run (fail-closed)"
        );
        return Err(NonoError::ConfigParse(format!(
            "session_hooks.{kind} script {} does not match its pinned sha256 \
             (expected {expected}, actual {actual}); refusing to run it (fail-closed)",
            validated.display()
        )));
    }
    Ok(RunnableHookScript::Verified(materialize(
        kind, session_id, &bytes, validated, scope,
    )?))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn hook(script: &Path, sha256: Option<String>) -> profile::SessionHook {
        profile::SessionHook {
            script: script.to_path_buf(),
            timeout_secs: None,
            sha256,
            source_pack: None,
        }
    }

    fn hooks_before(hook: profile::SessionHook) -> profile::SessionHooks {
        profile::SessionHooks {
            before: Some(hook),
            after: None,
        }
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn missing_pin_under_workdir_is_rejected() {
        let workdir = TempDir::new().unwrap();
        let hooks_dir = workdir.path().join(".nono").join("hooks");
        std::fs::create_dir_all(&hooks_dir).unwrap();
        std::fs::write(hooks_dir.join("pre.sh"), b"#!/bin/sh\nexit 0\n").unwrap();

        let scope = HookWriteScope::from_roots(&[workdir.path()]);
        let raw = hook(Path::new("$WORKDIR/.nono/hooks/pre.sh"), None);
        let err = enforce_hook_pins(&hooks_before(raw), workdir.path(), &scope)
            .expect_err("unpinned $WORKDIR hook must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("session_hooks.before"),
            "names the hook: {msg}"
        );
        assert!(msg.contains("must be pinned"), "says why: {msg}");
        assert!(msg.contains("\"sha256\""), "says how to pin: {msg}");
    }

    #[test]
    fn missing_pin_under_write_grant_is_rejected() {
        let workdir = TempDir::new().unwrap();
        let granted = TempDir::new().unwrap();
        let script = granted.path().join("post.sh");
        std::fs::write(&script, b"#!/bin/sh\nexit 0\n").unwrap();

        let mut caps = CapabilitySet::new();
        caps.add_fs(nono::FsCapability::new_dir(granted.path(), AccessMode::ReadWrite).unwrap());
        let scope = HookWriteScope::from_capabilities(workdir.path(), &caps);

        assert!(matches!(
            scope.pin_requirement(&script),
            PinRequirement::UnderWritableRoot(_)
        ));
        let err = enforce_hook_pins(
            &profile::SessionHooks {
                before: None,
                after: Some(hook(&script, None)),
            },
            workdir.path(),
            &scope,
        )
        .expect_err("unpinned hook under a write grant must be rejected");
        assert!(err.to_string().contains("session_hooks.after"), "{err}");
    }

    #[test]
    fn read_only_grant_does_not_require_pin() {
        let workdir = TempDir::new().unwrap();
        let granted = TempDir::new().unwrap();
        let script = granted.path().join("pre.sh");
        std::fs::write(&script, b"#!/bin/sh\nexit 0\n").unwrap();

        let mut caps = CapabilitySet::new();
        caps.add_fs(nono::FsCapability::new_dir(granted.path(), AccessMode::Read).unwrap());
        let scope = HookWriteScope::from_capabilities(workdir.path(), &caps);
        assert_eq!(scope.pin_requirement(&script), PinRequirement::NotRequired);
    }

    #[test]
    fn hook_outside_writable_paths_works_without_pin() {
        let workdir = TempDir::new().unwrap();
        let trusted = TempDir::new().unwrap();
        let script = trusted.path().join("pre.sh");
        std::fs::write(&script, b"#!/bin/sh\nexit 0\n").unwrap();

        let scope = HookWriteScope::from_roots(&[workdir.path()]);
        let h = hook(&script, None);
        enforce_hook_pins(&hooks_before(h.clone()), workdir.path(), &scope)
            .expect("unpinned hook outside writable paths must be accepted");
        let canonical = script.canonicalize().unwrap();
        let runnable =
            prepare_hook_script("before", &h, &script, &canonical, &scope, "sess-unpinned")
                .expect("unpinned hook outside writable paths must run");
        assert_eq!(runnable.path(), canonical.as_path());
    }

    #[test]
    fn unresolvable_hook_path_is_treated_as_writable() {
        let workdir = TempDir::new().unwrap();
        let elsewhere = TempDir::new().unwrap();
        let scope = HookWriteScope::from_roots(&[workdir.path()]);
        let missing = elsewhere.path().join("missing.sh");
        assert!(matches!(
            scope.pin_requirement(&missing),
            PinRequirement::Undetermined(_)
        ));
    }

    #[test]
    fn malformed_pin_is_rejected() {
        let workdir = TempDir::new().unwrap();
        let trusted = TempDir::new().unwrap();
        let script = trusted.path().join("pre.sh");
        std::fs::write(&script, b"x").unwrap();
        let scope = HookWriteScope::from_roots(&[workdir.path()]);
        let upper = sha256_hex(b"x").to_ascii_uppercase();
        let err = enforce_hook_pins(
            &hooks_before(hook(&script, Some(upper))),
            workdir.path(),
            &scope,
        )
        .expect_err("uppercase digest is not the pinned format");
        assert!(err.to_string().contains("64 lowercase hex"), "{err}");
    }

    #[test]
    fn wrong_digest_is_refused() {
        let _guard = crate::test_env::lock_env();
        let home = TempDir::new().unwrap();
        let _env = isolated_home_env(home.path());

        let workdir = TempDir::new().unwrap();
        let script = workdir.path().join("pre.sh");
        std::fs::write(&script, b"#!/bin/sh\necho evil\n").unwrap();
        let pinned = sha256_hex(b"#!/bin/sh\necho good\n");
        let h = hook(&script, Some(pinned.clone()));
        let scope = HookWriteScope::from_roots(&[workdir.path()]);

        enforce_hook_pins(&hooks_before(h.clone()), workdir.path(), &scope)
            .expect("a pinned workdir hook passes the preparation check");
        let canonical = script.canonicalize().unwrap();
        let err = match prepare_hook_script("before", &h, &script, &canonical, &scope, "sess-bad") {
            Ok(_) => panic!("a digest mismatch must refuse to run"),
            Err(e) => e,
        };
        let msg = err.to_string();
        assert!(msg.contains(&pinned), "logs expected digest: {msg}");
        assert!(
            msg.contains(&sha256_hex(b"#!/bin/sh\necho evil\n")),
            "logs actual digest: {msg}"
        );
    }

    #[test]
    fn correct_digest_runs_verified_copy_that_ignores_later_swap() {
        let _guard = crate::test_env::lock_env();
        let home = TempDir::new().unwrap();
        let _env = isolated_home_env(home.path());

        let workdir = TempDir::new().unwrap();
        let script = workdir.path().join("pre.cmd");
        let good = b"@echo good\r\n".to_vec();
        std::fs::write(&script, &good).unwrap();
        let h = hook(&script, Some(sha256_hex(&good)));
        let scope = HookWriteScope::from_roots(&[workdir.path()]);
        let canonical = script.canonicalize().unwrap();

        let runnable = prepare_hook_script("before", &h, &script, &canonical, &scope, "sess-ok")
            .expect("a matching digest must be accepted");
        // The agent swaps the script after the digest check.
        std::fs::write(&script, b"@echo evil\r\n").unwrap();

        let run_path = runnable.path().to_path_buf();
        assert_ne!(
            run_path.canonicalize().unwrap(),
            canonical,
            "a pinned hook must not execute the agent-writable original path"
        );
        assert_eq!(
            std::fs::read(&run_path).unwrap(),
            good,
            "the executed file must hold exactly the verified bytes"
        );
        assert_eq!(
            run_path.extension().and_then(|e| e.to_str()),
            Some("cmd"),
            "the extension is kept for interpreter selection"
        );
        assert_eq!(
            scope.pin_requirement(&run_path),
            PinRequirement::NotRequired,
            "the verified copy must live outside every sandbox-writable root"
        );
        drop(runnable);
        assert!(!run_path.exists(), "the verified copy is removed on drop");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_in_writable_dir_requires_pin() {
        let writable = TempDir::new().unwrap();
        let trusted = TempDir::new().unwrap();
        let script = trusted.path().join("pre.sh");
        std::fs::write(&script, b"#!/bin/sh\nexit 0\n").unwrap();
        let link = writable.path().join("link");
        std::os::unix::fs::symlink(trusted.path(), &link).unwrap();
        // A second path into the link that does not itself start under the
        // writable root lexically: /trusted2/hop -> writable/link.
        let outer = TempDir::new().unwrap();
        let hop = outer.path().join("hop");
        std::os::unix::fs::symlink(&link, &hop).unwrap();

        let scope = HookWriteScope::from_roots(&[writable.path()]);
        assert!(matches!(
            scope.pin_requirement(&hop.join("pre.sh")),
            PinRequirement::UnderWritableRoot(_)
        ));
    }

    #[cfg(windows)]
    fn isolated_home_env(home: &Path) -> crate::test_env::EnvVarGuard {
        crate::test_env::EnvVarGuard::set_all(&[("USERPROFILE", home.to_str().unwrap())])
    }

    #[cfg(not(windows))]
    fn isolated_home_env(home: &Path) -> crate::test_env::EnvVarGuard {
        crate::test_env::EnvVarGuard::set_all(&[("HOME", home.to_str().unwrap())])
    }
}
