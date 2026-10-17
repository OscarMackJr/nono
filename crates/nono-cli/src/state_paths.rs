//! XDG-based paths for nono runtime state (audit trails, session registry, rollbacks).
//!
//! Canonical storage lives under `$XDG_STATE_HOME/nono/` (default
//! `~/.local/state/nono/`). Until v1.0.0, reads also fall back to legacy
//! `~/.nono/{audit,sessions,rollbacks}/` trees with a one-time deprecation warning.

use nono::{try_canonicalize, Result};
// `NonoError` is only constructed in the Windows-only `%LOCALAPPDATA%` arm of
// `user_state_dir`; importing it unconditionally is an unused-import error under
// `-Dwarnings` on Linux/macOS.
#[cfg(target_os = "windows")]
use nono::NonoError;
use std::cell::Cell;
use std::path::{Path, PathBuf};

const LEGACY_HOME_SUBDIR: &str = ".nono";
const LEGACY_REMOVE_BY: &str = "v1.0.0";

thread_local! {
    static LEGACY_AUDIT_WARNED: Cell<bool> = const { Cell::new(false) };
    static LEGACY_SESSIONS_WARNED: Cell<bool> = const { Cell::new(false) };
    static LEGACY_ROLLBACK_WARNED: Cell<bool> = const { Cell::new(false) };
}

/// Resolve the XDG state base directory (`$XDG_STATE_HOME`, default `~/.local/state`).
///
/// When `$XDG_STATE_HOME` is unset, nono uses `$HOME/.local/state` on every platform
/// (same convention as `gh`, Claude Code, and profile `$XDG_STATE_HOME` expansion),
/// not macOS `~/Library/Application Support`.
///
/// PARTIAL→CI: only compiled on non-Windows targets; dead-code suppressed on the
/// Windows host build. CI exercises this path on Linux and macOS runners.
#[cfg_attr(target_os = "windows", allow(dead_code))]
fn resolve_xdg_state_base() -> Result<PathBuf> {
    if let Ok(raw) = std::env::var("XDG_STATE_HOME") {
        let path = PathBuf::from(&raw);
        if path.is_absolute() {
            return Ok(path);
        }
        tracing::warn!(
            "Ignoring invalid XDG_STATE_HOME='{}' (must be absolute), falling back to default state dir",
            raw
        );
    }

    let home = PathBuf::from(crate::config::validated_home()?);
    Ok(home.join(".local").join("state"))
}

/// Resolve `$XDG_STATE_HOME/nono` (default `~/.local/state/nono`) on Unix,
/// or `%LOCALAPPDATA%\nono` on Windows (D-02: Windows arm).
///
/// On Windows, `dirs::state_dir()` returns `None` (XDG state is Linux-only),
/// so the Windows path maps explicitly to `%LOCALAPPDATA%\nono` — consistent
/// with the v3.0 provisioner which uses `%LOCALAPPDATA%\nono\workspace`.
pub fn user_state_dir() -> Result<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let local_app_data = std::env::var("LOCALAPPDATA")
            .map_err(|_| NonoError::Setup("state_paths: %LOCALAPPDATA% is not set".to_string()))?;
        if local_app_data.trim().is_empty() {
            return Err(NonoError::Setup(
                "state_paths: %LOCALAPPDATA% is empty".to_string(),
            ));
        }
        Ok(PathBuf::from(local_app_data).join("nono"))
    }
    #[cfg(not(target_os = "windows"))]
    Ok(resolve_xdg_state_base()?.join("nono"))
}

/// Legacy `~/.nono` root (pre-XDG audit, session, and rollback data).
pub fn legacy_home_state_root() -> Result<PathBuf> {
    let home = PathBuf::from(crate::config::validated_home()?);
    Ok(home.join(LEGACY_HOME_SUBDIR))
}

/// Primary audit root: `$XDG_STATE_HOME/nono/audit/`.
pub fn audit_root() -> Result<PathBuf> {
    Ok(user_state_dir()?.join("audit"))
}

/// Legacy audit root: `~/.nono/audit/` (read fallback until v1.0.0).
pub fn legacy_audit_root() -> Result<PathBuf> {
    Ok(legacy_home_state_root()?.join("audit"))
}

/// Primary session registry: `$XDG_STATE_HOME/nono/sessions/`.
pub fn sessions_dir() -> Result<PathBuf> {
    Ok(user_state_dir()?.join("sessions"))
}

/// Legacy session registry: `~/.nono/sessions/` (read fallback until v1.0.0).
pub fn legacy_sessions_dir() -> Result<PathBuf> {
    Ok(legacy_home_state_root()?.join("sessions"))
}

/// Primary rollback root: `$XDG_STATE_HOME/nono/rollbacks/`.
pub fn rollback_root() -> Result<PathBuf> {
    Ok(user_state_dir()?.join("rollbacks"))
}

/// Legacy rollback root: `~/.nono/rollbacks/` (read fallback until v1.0.0).
pub fn legacy_rollback_root() -> Result<PathBuf> {
    Ok(legacy_home_state_root()?.join("rollbacks"))
}

/// Audit roots to scan when discovering or loading sessions (primary first).
pub fn audit_discovery_roots() -> Result<Vec<PathBuf>> {
    let primary = audit_root()?;
    let mut roots = vec![primary.clone()];
    if let Ok(legacy) = legacy_audit_root() {
        if legacy != primary {
            roots.push(legacy);
        }
    }
    Ok(roots)
}

/// Session registry directories to scan when listing or loading (primary first).
pub fn session_registry_dirs_for_read() -> Result<Vec<PathBuf>> {
    let primary = sessions_dir()?;
    let mut dirs = vec![primary.clone()];
    if let Ok(legacy) = legacy_sessions_dir() {
        if legacy != primary {
            dirs.push(legacy);
        }
    }
    Ok(dirs)
}

/// Rollback roots to scan when discovering or loading sessions (primary first).
pub fn rollback_discovery_roots() -> Result<Vec<PathBuf>> {
    let primary = rollback_root()?;
    let mut roots = vec![primary.clone()];
    if let Ok(legacy) = legacy_rollback_root() {
        if legacy != primary {
            roots.push(legacy);
        }
    }
    Ok(roots)
}

/// Returns true when any rollback root directory exists.
pub fn any_rollback_root_exists() -> Result<bool> {
    Ok(rollback_discovery_roots()?.iter().any(|root| root.exists()))
}

/// Protected state roots that must not be grantable to sandboxed children.
pub fn protected_state_roots() -> Result<Vec<PathBuf>> {
    let mut roots = vec![
        try_canonicalize(&legacy_home_state_root()?),
        try_canonicalize(&user_state_dir()?),
    ];
    roots.sort();
    roots.dedup();
    Ok(roots)
}

/// Emit a one-time warning when legacy audit data is read.
pub(crate) fn warn_legacy_audit_path(path: &Path) {
    LEGACY_AUDIT_WARNED.with(|warned| {
        if warned.get() {
            return;
        }
        warned.set(true);
        eprintln!(
            "warning: reading audit data from deprecated path {} (will be removed in {LEGACY_REMOVE_BY}); \
             new audit data is stored under $XDG_STATE_HOME/nono/audit/ (default ~/.local/state/nono/audit/)",
            path.display(),
        );
    });
}

fn warn_legacy_sessions_path(path: &Path) {
    LEGACY_SESSIONS_WARNED.with(|warned| {
        if warned.get() {
            return;
        }
        warned.set(true);
        eprintln!(
            "warning: reading session registry from deprecated path {} (will be removed in {LEGACY_REMOVE_BY}); \
             new session files are stored under $XDG_STATE_HOME/nono/sessions/ (default ~/.local/state/nono/sessions/)",
            path.display(),
        );
    });
}

fn warn_legacy_rollback_path(path: &Path) {
    LEGACY_ROLLBACK_WARNED.with(|warned| {
        if warned.get() {
            return;
        }
        warned.set(true);
        eprintln!(
            "warning: reading rollback data from deprecated path {} (will be removed in {LEGACY_REMOVE_BY}); \
             new rollback data is stored under $XDG_STATE_HOME/nono/rollbacks/ (default ~/.local/state/nono/rollbacks/)",
            path.display(),
        );
    });
}

/// Pre-canonicalized primary and legacy roots for legacy-path detection.
///
/// Resolve once before iterating session directories to avoid repeated env lookups
/// and to compare paths consistently on macOS (/Users vs /private/Users).
pub struct LegacyRootSet {
    primary_audit: PathBuf,
    legacy_audit: PathBuf,
    primary_rollback: PathBuf,
    legacy_rollback: PathBuf,
    primary_sessions: PathBuf,
    legacy_sessions: PathBuf,
}

impl LegacyRootSet {
    pub fn resolve() -> Result<Self> {
        Ok(Self {
            primary_audit: try_canonicalize(&audit_root()?),
            legacy_audit: try_canonicalize(&legacy_audit_root()?),
            primary_rollback: try_canonicalize(&rollback_root()?),
            legacy_rollback: try_canonicalize(&legacy_rollback_root()?),
            primary_sessions: try_canonicalize(&sessions_dir()?),
            legacy_sessions: try_canonicalize(&legacy_sessions_dir()?),
        })
    }

    fn is_under_legacy(path: &Path, legacy: &Path, primary: &Path) -> bool {
        if legacy == primary {
            return false;
        }
        let path = try_canonicalize(path);
        path.starts_with(legacy) && !path.starts_with(primary)
    }

    /// Warn once after successfully reading audit metadata from a legacy tree.
    pub fn warn_if_legacy_audit_data_read(&self, session_dir: &Path) {
        if Self::is_under_legacy(session_dir, &self.legacy_audit, &self.primary_audit) {
            warn_legacy_audit_path(&self.legacy_audit);
            return;
        }
        if Self::is_under_legacy(session_dir, &self.legacy_rollback, &self.primary_rollback) {
            warn_legacy_rollback_path(&self.legacy_rollback);
        }
    }

    /// Warn once after successfully reading rollback metadata from a legacy tree.
    pub fn warn_if_legacy_rollback_data_read(&self, session_dir: &Path) {
        if Self::is_under_legacy(session_dir, &self.legacy_rollback, &self.primary_rollback) {
            warn_legacy_rollback_path(&self.legacy_rollback);
        }
    }

    /// Warn once after successfully reading a session registry file from a legacy tree.
    pub fn warn_if_legacy_session_file_read(&self, session_file: &Path) {
        if Self::is_under_legacy(session_file, &self.legacy_sessions, &self.primary_sessions) {
            warn_legacy_sessions_path(&self.legacy_sessions);
        }
    }
}

/// Result of measuring a directory tree: the bytes that could be counted and
/// the number of entries that could not be examined (fail-closed marker: a
/// non-zero `unreadable` means `bytes` is a lower bound, not an exact size).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct DirSize {
    pub bytes: u64,
    pub unreadable: u64,
}

pub(crate) fn calculate_dir_size_with(
    dir: &Path,
    metadata_fn: &dyn Fn(&walkdir::DirEntry) -> std::io::Result<std::fs::Metadata>,
) -> DirSize {
    let mut size = DirSize::default();
    let mut walker = walkdir::WalkDir::new(dir).follow_links(false).into_iter();
    loop {
        let entry = match walker.next() {
            None => break,
            Some(Ok(entry)) => entry,
            Some(Err(e)) => {
                // A missing root is a genuinely empty size; anything else is unknown.
                let root_missing = e.depth() == 0
                    && e.io_error()
                        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound);
                if !root_missing {
                    tracing::debug!("unreadable entry during size walk: {e}");
                    size.unreadable = size.unreadable.saturating_add(1);
                }
                continue;
            }
        };
        let meta = match metadata_fn(&entry) {
            Ok(meta) => meta,
            Err(e) => {
                tracing::debug!(
                    "unreadable metadata for {} during size walk: {e}",
                    entry.path().display()
                );
                size.unreadable = size.unreadable.saturating_add(1);
                continue;
            }
        };
        if nono::undo::is_link_or_reparse(&meta) {
            // Links contribute nothing and are never descended into.
            if entry.file_type().is_dir() {
                walker.skip_current_dir();
            }
            continue;
        }
        if meta.is_file() {
            size.bytes = size.bytes.saturating_add(meta.len());
        }
    }
    size
}

pub(crate) fn calculate_dir_size(dir: &Path) -> DirSize {
    calculate_dir_size_with(dir, &|e| e.metadata().map_err(std::io::Error::from))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::test_env::{EnvVarGuard, ENV_LOCK};
    use std::fs;

    #[test]
    fn dir_size_sums_regular_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), b"hello").unwrap();
        fs::write(dir.path().join("b.txt"), b"world!").unwrap();
        let size = calculate_dir_size(dir.path());
        assert_eq!(
            size,
            DirSize {
                bytes: 11,
                unreadable: 0
            }
        );
    }

    #[test]
    fn dir_size_counts_unreadable_via_injected_metadata_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("ok.txt"), b"hello").unwrap();
        fs::write(dir.path().join("bad.txt"), b"world!").unwrap();
        let size = calculate_dir_size_with(dir.path(), &|e| {
            if e.file_name() == "bad.txt" {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "injected",
                ))
            } else {
                e.metadata().map_err(std::io::Error::from)
            }
        });
        assert_eq!(size.unreadable, 1);
        assert_eq!(size.bytes, 5);
    }

    #[cfg(unix)]
    #[test]
    fn dir_size_counts_unreadable_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("locked");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("f"), b"x").unwrap();
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).unwrap();
        // Root (or a permissive ACL) can still read a 000 directory; detect that
        // empirically instead of via euid.
        if fs::read_dir(&sub).is_ok() {
            eprintln!(
                "process can read a mode-000 directory (root): cannot deny access;                  injected-error test covers this"
            );
            fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }
        let size = calculate_dir_size(dir.path());
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(size.unreadable >= 1, "got {size:?}");
    }

    #[cfg(windows)]
    #[test]
    fn dir_size_counts_unreadable_directory_windows() {
        // Windows twin of the mode-000 test: deny "list folder" to Everyone on a
        // subdirectory so `read_dir` fails during the walk.
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("locked");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("f"), b"x").unwrap();
        let icacls = |args: &[&str]| {
            std::process::Command::new("icacls")
                .arg(&sub)
                .args(args)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        };
        if !icacls(&["/deny", "*S-1-1-0:(RD)"]) {
            eprintln!("icacls could not deny list access: cannot build the fixture");
            return;
        }
        let denied = fs::read_dir(&sub).is_err();
        let size = calculate_dir_size(dir.path());
        let _ = icacls(&["/remove:d", "*S-1-1-0"]);
        if !denied {
            eprintln!("process can still list the denied directory: fixture not effective");
            return;
        }
        assert!(size.unreadable >= 1, "got {size:?}");
    }

    #[test]
    fn dir_size_does_not_follow_link_or_cycle() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("real.bin"), b"12345").unwrap();
        let link = dir.path().join("loop");
        crate::test_links::make_dir_link(&link, dir.path());
        crate::test_links::assert_is_link(&link);
        let size = calculate_dir_size(dir.path());
        assert_eq!(
            size,
            DirSize {
                bytes: 5,
                unreadable: 0
            }
        );
    }

    #[test]
    fn dir_size_ignores_file_link_target() {
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("big.bin");
        fs::write(&target, vec![0u8; 100]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("flink");
        crate::test_links::make_file_link(&link, &target);
        crate::test_links::assert_is_link(&link);
        let size = calculate_dir_size(dir.path());
        assert_eq!(
            size,
            DirSize {
                bytes: 0,
                unreadable: 0
            }
        );
    }

    fn isolated_env(base: &Path) -> (EnvVarGuard, PathBuf) {
        let home = base.join("home");
        let state = base.join("state");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&state).unwrap();
        let home_str = home.to_string_lossy().to_string();
        let state_str = state.to_string_lossy().to_string();
        let guard = EnvVarGuard::set_all(&[("HOME", &home_str), ("XDG_STATE_HOME", &state_str)]);
        (guard, home)
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn default_state_base_uses_local_state_without_xdg_env() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let home_str = home.to_string_lossy().to_string();
        let _env = EnvVarGuard::set_all(&[("HOME", &home_str)]);
        assert_eq!(
            user_state_dir().unwrap(),
            home.join(".local").join("state").join("nono")
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn canonical_paths_use_xdg_state_home() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let (_env, home) = isolated_env(tmp.path());

        assert_eq!(
            audit_root().unwrap(),
            tmp.path().join("state").join("nono").join("audit")
        );
        assert_eq!(
            sessions_dir().unwrap(),
            tmp.path().join("state").join("nono").join("sessions")
        );
        assert_eq!(
            legacy_audit_root().unwrap(),
            home.join(".nono").join("audit")
        );
        assert_eq!(
            legacy_sessions_dir().unwrap(),
            home.join(".nono").join("sessions")
        );
        assert_eq!(
            rollback_root().unwrap(),
            tmp.path().join("state").join("nono").join("rollbacks")
        );
        assert_eq!(
            legacy_rollback_root().unwrap(),
            home.join(".nono").join("rollbacks")
        );
    }

    #[test]
    fn protected_roots_include_both_legacy_and_xdg() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let (_env, home) = isolated_env(tmp.path());

        let roots = protected_state_roots().unwrap();
        assert_eq!(roots.len(), 2);
        assert!(roots.iter().any(|p| p.ends_with(".nono")));
        assert!(roots
            .iter()
            .any(|p| p.ends_with("nono") && !p.ends_with(".nono")));
        let _ = home;
    }

    #[test]
    fn audit_discovery_roots_lists_primary_before_legacy() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let (_env, _home) = isolated_env(tmp.path());

        let roots = audit_discovery_roots().unwrap();
        assert_eq!(roots.len(), 2);
        assert!(roots[0].ends_with("nono/audit"));
        assert!(roots[1].ends_with(".nono/audit"));
    }

    #[test]
    fn rollback_discovery_roots_lists_primary_before_legacy() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let (_env, _home) = isolated_env(tmp.path());

        let roots = rollback_discovery_roots().unwrap();
        assert_eq!(roots.len(), 2);
        assert!(roots[0].ends_with("nono/rollbacks"));
        assert!(roots[1].ends_with(".nono/rollbacks"));
    }
}
