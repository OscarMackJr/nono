//! Link and reparse-point handling for the snapshot walk (Phase 123, D-10/D-11).
//!
//! The snapshot walker runs in the unsandboxed supervisor over a tree the
//! sandboxed agent can write to. Anything the agent can plant there (symlink,
//! junction, mount point, cloud placeholder, dedup file) must be recorded as a
//! link and never read through. Every type test in the walk goes through
//! [`is_link_or_reparse`] over lstat-class metadata.

use super::types::LinkEntry;
use crate::error::{NonoError, Result};
use std::fs;
use std::path::Path;

/// `FILE_ATTRIBUTE_REPARSE_POINT`.
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// Pure bit test for the Windows reparse-point attribute.
///
/// Exposed as a plain function over a `u32` so it is unit-testable on every
/// host. Non-symlink reparse tags (cloud placeholders, dedup) do not report
/// `is_symlink()`, so the attribute bit is the authoritative signal.
pub(crate) const fn is_reparse_attributes(attrs: u32) -> bool {
    attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(windows)]
fn attributes(meta: &fs::Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes()
}

#[cfg(not(windows))]
fn attributes(_meta: &fs::Metadata) -> u32 {
    0
}

/// True when `meta` (from `symlink_metadata`, `DirEntry::metadata` or an open
/// handle, never from a link-following call) describes a symlink, junction,
/// mount point or any other reparse point.
#[must_use]
pub fn is_link_or_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink() || is_reparse_attributes(attributes(meta))
}

/// Build the manifest record for a link: the path plus the target string, or
/// `None` when the target is not captured (non-symlink reparse point or an
/// unreadable link).
#[must_use]
pub fn read_link_entry(path: &Path) -> LinkEntry {
    LinkEntry {
        path: path.to_path_buf(),
        target: fs::read_link(path)
            .ok()
            .map(|t| t.to_string_lossy().into_owned()),
    }
}

/// Open `path` for reading, refusing to follow or read through a link.
///
/// Unix: `O_NOFOLLOW` makes the open itself fail on a final-component
/// symlink. Windows: `FILE_FLAG_OPEN_REPARSE_POINT` stops the open from
/// following, and the attribute bit is then checked on the OPEN HANDLE (not on
/// the path), so the check and the read refer to the same object.
///
/// Accepted residual: these flags cover only the leaf component. An
/// intermediate DIRECTORY swapped for a link between the walk and this open is
/// not detected here; restore re-validates parents via
/// `validate_restore_target`, and exploiting the window requires an agent
/// racing the supervisor walk.
pub(crate) fn open_regular_nofollow(path: &Path) -> Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    let file = opts.open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return NonoError::Snapshot(format!(
                "Refusing to read through link: {}",
                path.display()
            ));
        }
        NonoError::Snapshot(format!("Failed to open {}: {e}", path.display()))
    })?;

    let meta = file.metadata().map_err(|e| {
        NonoError::Snapshot(format!(
            "Failed to read handle metadata for {}: {e}",
            path.display()
        ))
    })?;
    if is_link_or_reparse(&meta) {
        return Err(NonoError::Snapshot(format!(
            "Refusing to read through link or reparse point: {}",
            path.display()
        )));
    }
    Ok(file)
}

/// Test fixtures. Creation failure PANICS (a fixture that silently skips lets
/// a containment test pass vacuously) and every helper asserts the result is a
/// real link.
#[cfg(test)]
pub(crate) mod fixtures {
    use super::{attributes, is_reparse_attributes};
    use std::path::Path;

    /// Assert `path` is a real symlink or reparse point.
    pub(crate) fn assert_is_link(path: &Path) {
        let meta = std::fs::symlink_metadata(path)
            .unwrap_or_else(|e| panic!("fixture link {} is missing: {e}", path.display()));
        assert!(
            meta.file_type().is_symlink() || is_reparse_attributes(attributes(&meta)),
            "fixture {} was created but is not a real link",
            path.display()
        );
    }

    /// Directory link `link` -> `target` (junction on Windows, symlink elsewhere).
    pub(crate) fn make_dir_link(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let root = std::env::var_os("SystemRoot")
                .unwrap_or_else(|| panic!("SystemRoot is not set; cannot locate cmd.exe"));
            let cmd = Path::new(&root).join("System32").join("cmd.exe");
            let out = std::process::Command::new(cmd)
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(link)
                .arg(target)
                .output()
                .unwrap_or_else(|e| panic!("failed to spawn mklink /J: {e}"));
            assert!(
                out.status.success(),
                "mklink /J {} {} failed: {}{}",
                link.display(),
                target.display(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(target, link).unwrap_or_else(|e| {
                panic!(
                    "symlink {} -> {} failed: {e}",
                    link.display(),
                    target.display()
                )
            });
        }
        assert_is_link(link);
    }

    /// File link `link` -> `target`.
    pub(crate) fn make_file_link(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link).unwrap_or_else(|e| {
                panic!(
                    "symlink_file {} -> {} failed (needs Developer Mode or elevation): {e}",
                    link.display(),
                    target.display()
                )
            });
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(target, link).unwrap_or_else(|e| {
                panic!(
                    "symlink {} -> {} failed: {e}",
                    link.display(),
                    target.display()
                )
            });
        }
        assert_is_link(link);
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::{make_dir_link, make_file_link};
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn reparse_attribute_without_symlink_tag_is_a_link() {
        assert!(is_reparse_attributes(0x400));
        assert!(is_reparse_attributes(0x410));
        assert!(!is_reparse_attributes(0x20));
        assert!(!is_reparse_attributes(0));
    }

    #[test]
    fn read_link_entry_records_target_or_marker() {
        let dir = TempDir::new().expect("tempdir");
        let target = dir.path().join("target.txt");
        fs::write(&target, b"x").expect("write");
        let link = dir.path().join("link.txt");
        make_file_link(&link, &target);
        let entry = read_link_entry(&link);
        assert_eq!(entry.path, link);
        assert!(entry.target.is_some(), "symlink target must be recorded");

        // A non-link entry has no readable target: recorded as the marker.
        let entry = read_link_entry(&target);
        assert_eq!(entry.target, None);
    }

    #[test]
    fn open_regular_nofollow_refuses_link_on_handle() {
        let dir = TempDir::new().expect("tempdir");
        let target = dir.path().join("target.txt");
        fs::write(&target, b"secret").expect("write");
        let link = dir.path().join("link.txt");
        make_file_link(&link, &target);
        let err = open_regular_nofollow(&link).expect_err("link must be refused");
        assert!(err.to_string().contains("link"), "got: {err}");

        // A regular file still opens.
        open_regular_nofollow(&target).expect("regular file opens");
    }

    #[test]
    fn open_regular_nofollow_does_not_open_dir_link_as_file() {
        let dir = TempDir::new().expect("tempdir");
        let real = dir.path().join("real");
        fs::create_dir(&real).expect("mkdir");
        let link = dir.path().join("dirlink");
        make_dir_link(&link, &real);
        assert!(open_regular_nofollow(&link).is_err());
    }
}
