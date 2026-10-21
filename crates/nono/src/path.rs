//! Path utilities shared across nono library and CLI.

use std::path::{Path, PathBuf};

/// Canonicalize a path using an ancestor-walk fallback.
///
/// Unlike `std::fs::canonicalize`, this never returns an error for
/// non-existent paths. When the full path cannot be canonicalized (e.g. a
/// path component doesn't exist yet), it walks up to find the longest
/// existing ancestor, canonicalizes that, and re-appends the remaining
/// components.
///
/// This correctly handles macOS symlinks such as `/tmp` → `/private/tmp`
/// even when the leaf path does not exist yet.
pub fn try_canonicalize(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    try_canonicalize_ancestor_walk(path)
}

/// Ancestor-walk canonicalization, skipping the initial `canonicalize()` attempt.
///
/// Use this when `std::fs::canonicalize` has already been tried and failed,
/// to avoid a redundant syscall.
pub(crate) fn try_canonicalize_ancestor_walk(path: &Path) -> PathBuf {
    let mut remaining = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(canonical) = current.canonicalize() {
            let mut result = canonical;
            for component in remaining.iter().rev() {
                result = result.join(component);
            }
            return result;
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

    path.to_path_buf()
}

/// Component-wise "starts with" comparison that agrees with how the OS treats
/// two spellings of one path (Phase 126 D-08).
///
/// On Windows both sides are stripped of `\\?\` / `\\?\UNC\` verbatim
/// prefixes and compared component by component with ASCII case folding
/// (D-22; callers canonicalize first so on-disk case is canonical). UNC paths
/// are compared on their redirector form (D-12); no 8.3 or junction
/// resolution is assumed. On other targets this is exactly
/// [`Path::starts_with`]. Never a string-prefix comparison.
#[must_use]
pub fn paths_start_with(path: &Path, prefix: &Path) -> bool {
    #[cfg(windows)]
    {
        let path = normalize_verbatim(path);
        let prefix = normalize_verbatim(prefix);
        let mut path_components = path.components();
        let mut prefix_components = prefix.components();
        loop {
            match (path_components.next(), prefix_components.next()) {
                (_, None) => return true,
                (None, Some(_)) => return false,
                (Some(left), Some(right)) => {
                    if !left.as_os_str().eq_ignore_ascii_case(right.as_os_str()) {
                        return false;
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        path.starts_with(prefix)
    }
}

/// Equality under the same rules as [`paths_start_with`].
#[must_use]
pub fn paths_eq(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        paths_start_with(a, b) && paths_start_with(b, a)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// Strip `\\?\UNC\` (to `\\`) and `\\?\` verbatim prefixes, then rebuild the
/// path from its components.
#[cfg(windows)]
fn normalize_verbatim(path: &Path) -> PathBuf {
    use std::path::Component;

    let raw = path.as_os_str().to_string_lossy();
    let stripped: PathBuf = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    };

    let mut normalized = PathBuf::new();
    for component in stripped.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(std::path::MAIN_SEPARATOR.to_string()),
            Component::CurDir => {}
            Component::ParentDir => normalized.push(".."),
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

/// A Windows path spelling that the launch-time deny check refuses (D-09).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsPathViolation {
    /// `:` outside the drive designator (NTFS alternate data stream).
    AlternateDataStream,
    /// `C:foo` (relative to the per-drive current directory).
    DriveRelative,
    /// Device and NT namespaces (dot-prefixed, GLOBALROOT, `\??\`).
    DeviceNamespace,
    /// A literal 8.3 short-name segment (`PROGRA~1`).
    ShortName,
}

impl std::fmt::Display for WindowsPathViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::AlternateDataStream => "alternate data stream (':' outside the drive designator)",
            Self::DriveRelative => "drive-relative path (drive letter without a separator)",
            Self::DeviceNamespace => "device or NT namespace path",
            Self::ShortName => "8.3 short-name segment ('~N')",
        })
    }
}

/// Pure syntax classification of a raw Windows path string (D-09).
///
/// Plain `\\?\X:\...` and `\\?\UNC\...` verbatim forms are stripped and
/// accepted. Wildcards are not violations here. The 8.3 rule flags any
/// segment of the shape `<1+ chars>~<1+ digits>[.ext]`, which also catches
/// legitimate names such as `backup~1` (accepted fail-closed overreach).
/// Callers must refuse non-UTF-8 paths themselves.
#[must_use]
pub fn windows_path_syntax_violation(raw: &str) -> Option<WindowsPathViolation> {
    // Treat '/' as a separator for classification (fail closed).
    let norm = raw.replace('/', "\\");
    let mut rest: &str = &norm;

    if let Some(after) = rest.strip_prefix(r"\\?\UNC\") {
        rest = after;
    } else if let Some(after) = rest.strip_prefix(r"\\?\") {
        let b = after.as_bytes();
        let is_disk = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
        if !is_disk {
            return Some(WindowsPathViolation::DeviceNamespace);
        }
        rest = after;
    } else if rest.starts_with(r"\\.\") || rest.starts_with(r"\??\") || rest == r"\\." {
        return Some(WindowsPathViolation::DeviceNamespace);
    }

    // Drive designator.
    let b = rest.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        if b.len() == 2 || b[2] != b'\\' {
            return Some(WindowsPathViolation::DriveRelative);
        }
        rest = &rest[2..];
    }

    if rest.contains(':') {
        return Some(WindowsPathViolation::AlternateDataStream);
    }

    for segment in rest.split('\\') {
        let base = segment.split('.').next().unwrap_or("");
        if let Some(idx) = base.rfind('~') {
            let digits = &base[idx + 1..];
            if idx >= 1 && !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) {
                return Some(WindowsPathViolation::ShortName);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn paths_start_with_component_boundary() {
        assert!(paths_start_with(
            Path::new("/home/x/a"),
            Path::new("/home/x")
        ));
        assert!(!paths_start_with(
            Path::new("/homeevil"),
            Path::new("/home")
        ));
        assert!(!paths_start_with(
            Path::new("/home/x"),
            Path::new("/home/x/a")
        ));
    }

    #[test]
    fn paths_eq_reflexive_and_distinct() {
        assert!(paths_eq(Path::new("/a/b"), Path::new("/a/b")));
        assert!(!paths_eq(Path::new("/a/b"), Path::new("/a/c")));
    }

    #[cfg(not(windows))]
    #[test]
    fn paths_start_with_case_sensitive_off_windows() {
        assert!(!paths_start_with(
            Path::new("/Home/X"),
            Path::new("/home/x")
        ));
        assert!(!paths_eq(Path::new("/A"), Path::new("/a")));
    }

    #[cfg(windows)]
    #[test]
    fn paths_start_with_case_variant() {
        assert!(paths_start_with(
            Path::new(r"C:\Users\X\.ssh\id"),
            Path::new(r"c:\users\x\.SSH")
        ));
        assert!(!paths_start_with(
            Path::new(r"C:\Users\X\.sshkeys"),
            Path::new(r"c:\users\x\.SSH")
        ));
        assert!(!paths_start_with(
            Path::new(r"C:\homeevil"),
            Path::new(r"C:\home")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn paths_start_with_verbatim_prefix() {
        assert!(paths_start_with(
            Path::new(r"\\?\C:\Users\X"),
            Path::new(r"C:\users\x")
        ));
        assert!(paths_start_with(
            Path::new(r"C:\Users\X\a"),
            Path::new(r"\\?\c:\users\x")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn paths_start_with_unc_verbatim() {
        assert!(paths_start_with(
            Path::new(r"\\?\UNC\srv\share\a"),
            Path::new(r"\\srv\SHARE")
        ));
        assert!(!paths_start_with(
            Path::new(r"\\?\UNC\srv\share2\a"),
            Path::new(r"\\srv\SHARE")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn paths_eq_spellings() {
        assert!(paths_eq(
            Path::new(r"\\?\C:\Users\X"),
            Path::new(r"c:\USERS\x")
        ));
        assert!(!paths_eq(
            Path::new(r"C:\Users\X\a"),
            Path::new(r"C:\Users\X")
        ));
    }

    #[test]
    fn syntax_violation_ads() {
        assert_eq!(
            windows_path_syntax_violation(r"C:\a\b.txt:hidden"),
            Some(WindowsPathViolation::AlternateDataStream)
        );
    }

    #[test]
    fn syntax_violation_drive_relative() {
        assert_eq!(
            windows_path_syntax_violation("C:foo"),
            Some(WindowsPathViolation::DriveRelative)
        );
        assert_eq!(
            windows_path_syntax_violation("C:"),
            Some(WindowsPathViolation::DriveRelative)
        );
    }

    #[test]
    fn syntax_violation_device_namespace() {
        for raw in [
            r"\\.\pipe\x",
            r"\\?\GLOBALROOT\Device\x",
            r"\??\C:\x",
            r"\\?\Volume{1234}\x",
        ] {
            assert_eq!(
                windows_path_syntax_violation(raw),
                Some(WindowsPathViolation::DeviceNamespace),
                "{raw}"
            );
        }
    }

    #[test]
    fn syntax_violation_short_name() {
        for raw in [r"C:\PROGRA~1\x", r"C:\a\backup~1", r"C:\a\FOO~12.TXT"] {
            assert_eq!(
                windows_path_syntax_violation(raw),
                Some(WindowsPathViolation::ShortName),
                "{raw}"
            );
        }
    }

    #[test]
    fn syntax_violation_accepts_plain_forms() {
        for raw in [
            r"C:\a\b",
            r"\\?\C:\a\b",
            r"\\?\UNC\srv\share\a",
            r"\\srv\share\a",
            r"C:\a\~tilde",
            r"C:\a\x~y",
        ] {
            assert_eq!(windows_path_syntax_violation(raw), None, "{raw}");
        }
    }

    #[test]
    fn existing_path_canonicalizes() {
        let dir = tempfile::tempdir().expect("test setup");
        let canonical = dir.path().canonicalize().expect("test setup");
        assert_eq!(try_canonicalize(dir.path()), canonical);
    }

    #[test]
    fn nonexistent_leaf_uses_ancestor() {
        let dir = tempfile::tempdir().expect("test setup");
        let canonical_dir = dir.path().canonicalize().expect("test setup");
        let nonexistent = dir.path().join("does_not_exist");
        let result = try_canonicalize(&nonexistent);
        assert_eq!(result, canonical_dir.join("does_not_exist"));
    }

    #[test]
    fn nonexistent_nested_uses_deepest_ancestor() {
        let dir = tempfile::tempdir().expect("test setup");
        let canonical_dir = dir.path().canonicalize().expect("test setup");
        let nonexistent = dir.path().join("a").join("b").join("c");
        let result = try_canonicalize(&nonexistent);
        assert_eq!(result, canonical_dir.join("a").join("b").join("c"));
    }

    #[test]
    fn existing_symlink_resolves_through() {
        let dir = tempfile::tempdir().expect("test setup");
        let real_file = dir.path().join("real.txt");
        fs::write(&real_file, "hello").expect("test setup");
        #[cfg(unix)]
        let link = dir.path().join("link.txt");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real_file, &link).expect("test setup");
        #[cfg(unix)]
        {
            let result = try_canonicalize(&link);
            assert_eq!(result, real_file.canonicalize().expect("test setup"));
        }
    }
}
