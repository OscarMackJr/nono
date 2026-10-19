//! Protection for nono's own state paths.
//!
//! These checks enforce a hard fail if initial sandbox capabilities overlap
//! with internal CLI state roots (`~/.nono` and `$XDG_STATE_HOME/nono`).

use nono::{CapabilitySet, NonoError, Result};
use std::path::{Path, PathBuf};

/// Resolved internal state roots that must not be accessible by the sandboxed child.
///
/// This is intentionally modeled as a list so configured/custom roots can be
/// added later without changing call sites.
pub struct ProtectedRoots {
    roots: Vec<PathBuf>,
}

impl ProtectedRoots {
    /// Build protected roots from current defaults.
    ///
    /// Protects both the legacy `~/.nono` tree and the canonical `$XDG_STATE_HOME/nono`
    /// runtime state directory (audit, sessions, rollbacks).
    pub fn from_defaults() -> Result<Self> {
        // Apply resolve_path (Windows verbatim-prefix normalization) to ensure
        // protected roots are in the same form as validated request paths.
        // state_paths::protected_state_roots() uses try_canonicalize which may
        // return \\?\ prefixed paths on Windows; resolve_path strips that prefix
        // for consistent component-wise comparison (D-01 Plan 88-02).
        let raw_roots = crate::state_paths::protected_state_roots()?;
        let roots = raw_roots.iter().map(|r| resolve_path(r)).collect();
        Ok(Self { roots })
    }

    /// Return a slice of protected root paths.
    pub fn as_paths(&self) -> &[PathBuf] {
        &self.roots
    }
}

/// Validate that no filesystem capability overlaps any protected root.
///
/// Overlap rules:
/// - Any file capability inside a protected root is rejected.
/// - Any directory capability inside a protected root is rejected.
/// - Any directory capability that is a parent of a protected root is rejected
///   (e.g. granting `~` would cover `~/.nono`).
pub fn validate_caps_against_protected_roots(
    caps: &CapabilitySet,
    protected_roots: &[PathBuf],
) -> Result<()> {
    // Fork divergence (upstream ee70922d): roots are already resolved at
    // construction time via ProtectedRoots::from_defaults → resolve_path
    // (which handles Windows verbatim-prefix normalization), so the
    // upstream's pre-canonicalize-once pattern is unnecessary here. The
    // fork's `resolve_path` is the Plan 22 Windows long-path defense.
    for cap in caps.fs_capabilities() {
        validate_requested_path_against_protected_roots(
            &cap.resolved,
            cap.is_file,
            &cap.source.to_string(),
            protected_roots,
            false,
        )?;
    }

    Ok(())
}

/// Validate an intended grant path before capability construction.
///
/// This catches protected-root overlaps even when requested paths don't exist
/// yet and are later skipped during capability creation.
pub fn validate_requested_path_against_protected_roots(
    path: &Path,
    is_file: bool,
    source: &str,
    protected_roots: &[PathBuf],
    allow_parent_of_protected: bool,
) -> Result<()> {
    // Fork divergence: retain resolve_path (Windows `\\?\` verbatim-prefix
    // normalization) — semantically equivalent to nono::try_canonicalize on
    // non-Windows; superset on Windows for safe component-wise comparison.
    //
    // Perf (upstream be384ee4): protected_roots are already resolved at
    // construction time via ProtectedRoots::from_defaults → resolve_path,
    // so iterate them directly instead of re-resolving per call. Fork's
    // path_starts_with handles component-wise comparison safely on Windows.
    let requested_path = resolve_path(path);

    for protected_root in protected_roots {
        let inside_protected = path_starts_with(&requested_path, protected_root);
        let parent_of_protected = !is_file && path_starts_with(protected_root, &requested_path);
        // Being inside a protected root is always an error.
        // Being a parent of a protected root is only blocked when the caller
        // has not explicitly opted in (e.g., unix socket directory grants
        // on directories that happen to contain a protected root).
        if inside_protected || (parent_of_protected && !allow_parent_of_protected) {
            return Err(NonoError::SandboxInit(format!(
                "Refusing to grant '{}' (source: {}) because it overlaps protected nono state root '{}'.",
                requested_path.display(),
                source,
                protected_root.display(),
            )));
        }
    }

    Ok(())
}

/// Return the protected root overlapped by a requested path, if any.
#[must_use]
#[cfg(not(target_os = "windows"))]
pub fn overlapping_protected_root(
    path: &Path,
    is_file: bool,
    protected_roots: &[PathBuf],
) -> Option<PathBuf> {
    // Fork divergence: retain resolve_path (Windows `\\?\` verbatim-prefix
    // normalization) — semantically equivalent to nono::try_canonicalize on
    // non-Windows; superset on Windows for safe component-wise comparison.
    //
    // Perf (upstream be384ee4): protected_roots are already resolved at
    // construction time, so iterate them directly.
    let requested_path = resolve_path(path);

    for protected_root in protected_roots {
        let inside_protected = path_starts_with(&requested_path, protected_root);
        let parent_of_protected = !is_file && path_starts_with(protected_root, &requested_path);
        if inside_protected || parent_of_protected {
            return Some(protected_root.clone());
        }
    }

    None
}

/// Cross-platform protected-root overlap test (upstream #1941, ADAPTED).
///
/// Unlike [`overlapping_protected_root`] this is not `cfg(not(windows))`: the
/// grant-suggestion guard runs on every host. Both sides are normalized.
#[must_use]
pub(crate) fn profile_save_target_overlaps_protected_root(
    path: &Path,
    is_file: bool,
    roots: &[PathBuf],
) -> bool {
    // Upstream's bare `try_canonicalize` returns `\\?\` paths on Windows that
    // never match the stripped stored roots (CR-03 shape), so BOTH sides go
    // through `resolve_path`, which strips verbatim prefixes. Containment is
    // component-wise (`path_starts_with`), never a string prefix.
    let requested = resolve_path(path);
    roots.iter().any(|root| {
        let root = resolve_path(root);
        let inside_protected = path_starts_with(&requested, &root);
        let parent_of_protected = !is_file && path_starts_with(&root, &requested);
        inside_protected || parent_of_protected
    })
}

/// Resolve path by canonicalizing the full path, or canonicalizing the longest
/// existing ancestor and appending remaining components.
///
/// Fork divergence (Plan 22 + Windows long-path handling): retains
/// `normalize_for_compare` to strip Windows `\\?\` and `\\??\\` verbatim
/// prefixes for safe component-wise comparison. Functionally equivalent to
/// upstream's `nono::try_canonicalize` (introduced by `bb3f512d`) on
/// non-Windows targets; superset on Windows.
fn resolve_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return normalize_for_compare(&canonical);
    }

    let mut remaining = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(canonical) = current.canonicalize() {
            let mut result = normalize_for_compare(&canonical);
            for component in remaining.iter().rev() {
                result = result.join(component);
            }
            return normalize_for_compare(&result);
        }

        match current.file_name() {
            Some(name) => {
                remaining.push(name.to_os_string());
                if !current.pop() {
                    break;
                }
            }
            None => break,
        }
    }

    normalize_for_compare(path)
}

#[cfg(target_os = "windows")]
fn normalize_for_compare(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();
    let without_verbatim = raw
        .replace("\\\\?\\UNC\\", r"\\")
        .replace("\\\\?\\", "")
        .replace("\\??\\", "");
    PathBuf::from(without_verbatim)
}

#[cfg(not(target_os = "windows"))]
fn normalize_for_compare(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Emit Seatbelt deny rules for all protected roots.
///
/// On macOS, this adds `(deny file-read-data ...)` and `(deny file-write* ...)`
/// platform rules for each protected root, preventing the sandboxed child from
/// accessing `~/.nono` even when a parent directory is granted.
///
/// Upstream-only as of Plan 34-04: the fork does not yet wire callers
/// (`proxy_runtime`, `sandbox_prepare`, `sandbox/macos`). Marked `dead_code`
/// allow because the surface is preserved for future macOS plans that will
/// adopt the caller side.
#[cfg(target_os = "macos")]
#[allow(dead_code)]
pub(crate) fn emit_protected_root_deny_rules(
    protected_roots: &[PathBuf],
    caps: &mut CapabilitySet,
) -> Result<()> {
    for root in protected_roots {
        let resolved = nono::try_canonicalize(root);
        emit_deny_rules_for_path(&resolved, caps)?;

        // Also emit for the canonical path if it differs (important on macOS
        // where paths like /var resolve to /private/var).
        if let Ok(canonical) = resolved.canonicalize() {
            if canonical != resolved {
                emit_deny_rules_for_path(&canonical, caps)?;
            }
        }
    }

    Ok(())
}

/// Emit Seatbelt deny rules for a single path.
///
/// Delegates to [`crate::policy::emit_macos_deny_rules_for_path`] so the
/// leaf-versus-subtree rule (including the recursive `subpath` network deny for
/// directories) has one definition shared with the live deny path.
///
/// NOTE: `emit_protected_root_deny_rules` is still unwired (no caller), so
/// protected roots do NOT block Unix-socket connects today; the live socket
/// coverage is `policy::add_deny_access_rules`. Wiring it is recorded as DEFER.
#[allow(dead_code)]
pub(crate) fn emit_deny_rules_for_path(path: &Path, caps: &mut CapabilitySet) -> Result<()> {
    crate::policy::emit_macos_deny_rules_for_path(path, caps)
}

#[cfg(target_os = "windows")]
fn path_starts_with(path: &Path, prefix: &Path) -> bool {
    let mut path_components = path.components();
    let mut prefix_components = prefix.components();

    loop {
        match (path_components.next(), prefix_components.next()) {
            (_, None) => return true,
            (None, Some(_)) => return false,
            (Some(left), Some(right)) => {
                let left = left.as_os_str().to_string_lossy();
                let right = right.as_os_str().to_string_lossy();
                if !left.eq_ignore_ascii_case(&right) {
                    return false;
                }
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn path_starts_with(path: &Path, prefix: &Path) -> bool {
    path.starts_with(prefix)
}

// Used in Windows cfg(test) — dead_code lint does not count test-only callers.
#[cfg(target_os = "windows")]
#[allow(dead_code)]
fn paths_equal(left: &Path, right: &Path) -> bool {
    path_starts_with(left, right) && path_starts_with(right, left)
}

#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
fn paths_equal(left: &Path, right: &Path) -> bool {
    left == right
}

#[cfg(test)]
mod tests {
    use super::*;
    use nono::{AccessMode, CapabilitySet, FsCapability};
    use tempfile::TempDir;

    #[test]
    fn blocks_parent_directory_capability() {
        let tmp = TempDir::new().expect("tmpdir");
        // Canonicalize to resolve platform symlinks (e.g. macOS /var -> /private/var)
        // so that the protected root path matches the resolved capability path.
        let parent = tmp.path().canonicalize().expect("canonical tmpdir");
        // Pre-resolve the root, per the contract -- see
        // requested_path_blocks_nonexistent_child_under_protected_root.
        let protected = resolve_path(&parent.join(".nono"));

        let mut caps = CapabilitySet::new();
        let cap = FsCapability::new_dir(&parent, AccessMode::ReadWrite).expect("dir cap");
        caps.add_fs(cap);

        let err = validate_caps_against_protected_roots(&caps, &[protected]).expect_err("blocked");
        assert!(
            err.to_string()
                .contains("overlaps protected nono state root"),
            "unexpected error: {err}",
        );
    }

    #[test]
    fn blocks_child_directory_capability() {
        let tmp = TempDir::new().expect("tmpdir");
        let canonical_tmp = tmp.path().canonicalize().expect("canonical tmpdir");
        let protected_raw = canonical_tmp.join(".nono");
        let child = protected_raw.join("rollbacks");
        std::fs::create_dir_all(&child).expect("mkdir");
        // Pre-resolve the root, per the contract -- see
        // requested_path_blocks_nonexistent_child_under_protected_root.
        let protected = resolve_path(&protected_raw);

        let mut caps = CapabilitySet::new();
        let cap = FsCapability::new_dir(&child, AccessMode::ReadWrite).expect("dir cap");
        caps.add_fs(cap);

        validate_caps_against_protected_roots(&caps, &[protected]).expect_err("blocked");
    }

    #[test]
    fn allows_unrelated_capability() {
        let tmp = TempDir::new().expect("tmpdir");
        let canonical_tmp = tmp.path().canonicalize().expect("canonical tmpdir");
        let protected = canonical_tmp.join(".nono");
        let workspace = canonical_tmp.join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir");

        let mut caps = CapabilitySet::new();
        let cap = FsCapability::new_dir(&workspace, AccessMode::ReadWrite).expect("dir cap");
        caps.add_fs(cap);

        validate_caps_against_protected_roots(&caps, &[protected]).expect("allowed");
    }

    #[test]
    fn requested_path_blocks_nonexistent_child_under_protected_root() {
        let tmp = TempDir::new().expect("tmpdir");
        let canonical_tmp = tmp.path().canonicalize().expect("canonical tmpdir");
        let protected_raw = canonical_tmp.join(".nono");
        std::fs::create_dir_all(&protected_raw).expect("mkdir");
        let child = protected_raw.join("rollbacks").join("future-session");
        // Protected roots must arrive ALREADY resolved -- see this function's
        // doc: production builds them via ProtectedRoots::from_defaults ->
        // resolve_path. Passing a raw `.canonicalize()` result is a contract
        // violation on Windows, where canonicalize returns a `\\?\`-verbatim
        // path while resolve_path STRIPS that prefix from the requested side.
        // The two then disagree at the first component (`\\?\C:` vs `C:`),
        // path_starts_with reports no overlap, and the guard returns Ok --
        // failing OPEN. That is why this test was red on every Windows host.
        let protected = resolve_path(&protected_raw);

        let err = validate_requested_path_against_protected_roots(
            &child,
            false,
            "CLI",
            &[protected],
            false,
        )
        .expect_err("blocked");
        assert!(
            err.to_string()
                .contains("overlaps protected nono state root"),
            "unexpected error: {err}",
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn overlapping_protected_root_reports_match() {
        let tmp = TempDir::new().expect("tmpdir");
        let canonical_tmp = tmp.path().canonicalize().expect("canonical tmpdir");
        let protected = canonical_tmp.join(".nono");
        std::fs::create_dir_all(&protected).expect("mkdir");
        let child = protected.join("rollbacks");

        let overlap = overlapping_protected_root(&child, false, std::slice::from_ref(&protected));
        let expected = std::fs::canonicalize(&protected).unwrap_or(protected);

        assert_eq!(overlap, Some(expected));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn protected_roots_include_current_windows_state_dir() {
        let roots = ProtectedRoots::from_defaults().expect("protected roots");
        let expected = resolve_path(
            &crate::config::user_state_dir().expect("windows user state dir should exist"),
        );
        assert!(
            roots
                .as_paths()
                .iter()
                .any(|root| paths_equal(root, &expected)),
            "protected roots should include current Windows state dir, got: {:?}",
            roots.as_paths()
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_protected_path_check_handles_verbatim_prefix_and_case_insensitive_drive_letters() {
        let tmp = TempDir::new().expect("tmpdir");
        let protected = tmp.path().join("StateRoot");
        std::fs::create_dir_all(protected.join("rollbacks")).expect("mkdir");

        let canonical = protected
            .join("rollbacks")
            .canonicalize()
            .expect("canonical");
        let raw = canonical.display().to_string();
        let verbatim = PathBuf::from(format!(r"\\?\{}", raw.to_ascii_uppercase()));
        let normalized_requested = resolve_path(&verbatim);
        let normalized_protected = resolve_path(&protected);

        assert!(
            path_starts_with(&normalized_requested, &normalized_protected),
            "normalized requested path should stay inside protected root:\nrequested={}\nprotected={}",
            normalized_requested.display(),
            normalized_protected.display()
        );
    }

    /// D-16 characterization: the protected-root emitter is delegated to the
    /// shared policy emitter, so a directory root gets a recursive `subpath`
    /// network deny. (`emit_protected_root_deny_rules` itself stays unwired.)
    #[test]
    fn deny_rules_for_directory_include_recursive_network_deny() {
        let tmp = TempDir::new().expect("tmpdir");
        let mut caps = CapabilitySet::new();
        emit_deny_rules_for_path(tmp.path(), &mut caps).expect("emit");
        let joined = caps.platform_rules().join("\n");
        assert!(
            joined.contains("allow file-read-metadata"),
            "should allow metadata: {joined}"
        );
        assert!(
            joined.contains("deny network-outbound") && joined.contains("(subpath"),
            "should recursively deny Unix socket connections: {joined}"
        );
        assert!(
            !joined.contains("deny network-outbound (path"),
            "directory must not get an exact-path network deny: {joined}"
        );
    }

    fn test_state_root() -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(r"C:\nono-test-home\.local\state\nono")
        }
        #[cfg(not(windows))]
        {
            PathBuf::from("/nono-test-home/.local/state/nono")
        }
    }

    #[test]
    fn overlap_includes_parent_of_protected_root() {
        let root = test_state_root();
        let roots = vec![root.clone()];
        let parent = root.parent().expect("root has a parent").to_path_buf();
        let grandparent = parent
            .parent()
            .expect("root has a grandparent")
            .to_path_buf();

        // Inside the root and the root itself overlap.
        assert!(profile_save_target_overlaps_protected_root(
            &root.join("sessions"),
            true,
            &roots
        ));
        assert!(profile_save_target_overlaps_protected_root(
            &root, false, &roots
        ));
        // A directory that CONTAINS the root overlaps (granting it would cover it).
        assert!(profile_save_target_overlaps_protected_root(
            &parent, false, &roots
        ));
        assert!(profile_save_target_overlaps_protected_root(
            &grandparent,
            false,
            &roots
        ));
        // A file target is never a parent of the root.
        assert!(!profile_save_target_overlaps_protected_root(
            &parent, true, &roots
        ));
        // A sibling does not overlap, and an empty root list never overlaps.
        assert!(!profile_save_target_overlaps_protected_root(
            &parent.join("sibling"),
            false,
            &roots
        ));
        assert!(!profile_save_target_overlaps_protected_root(
            &root,
            false,
            &[]
        ));
    }

    #[cfg(windows)]
    #[test]
    fn overlap_normalizes_verbatim_both_sides() {
        let plain = PathBuf::from(r"C:\nono-test-home\.local\state\nono");
        let verbatim = PathBuf::from(r"\\?\C:\nono-test-home\.local\state\nono");

        // Verbatim candidate against a plain stored root.
        assert!(profile_save_target_overlaps_protected_root(
            &verbatim.join("x"),
            true,
            std::slice::from_ref(&plain)
        ));
        // Plain candidate against a verbatim stored root.
        assert!(profile_save_target_overlaps_protected_root(
            &plain.join("x"),
            true,
            std::slice::from_ref(&verbatim)
        ));
        // Case differences on NTFS must not defeat the comparison.
        assert!(profile_save_target_overlaps_protected_root(
            Path::new(r"C:\NONO-TEST-HOME\.LOCAL\STATE\NONO\x"),
            true,
            std::slice::from_ref(&plain)
        ));
    }
}
