//! Test-only link fixture helpers (Phase 123, D-01).
//!
//! Unlike the best-effort `try_create_*` helpers elsewhere, creation failure
//! here PANICS: a fixture that silently skips would let a containment test
//! pass without ever exercising a link, which is exactly the vacuous-green
//! hazard this phase exists to prevent. Every helper asserts the result is a
//! real link.

use std::path::Path;

/// Assert that `path` is a real symlink or (Windows) reparse point.
pub(crate) fn assert_is_link(path: &Path) {
    let meta = std::fs::symlink_metadata(path)
        .unwrap_or_else(|e| panic!("fixture link {} is missing: {e}", path.display()));
    #[cfg(windows)]
    let is_link = {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_type().is_symlink() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let is_link = meta.file_type().is_symlink();
    assert!(
        is_link,
        "fixture {} was created but is not a real link",
        path.display()
    );
}

/// Create a directory link `link` -> `target` (junction on Windows, symlink
/// elsewhere). Panics on failure.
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

/// Create a file link `link` -> `target`. Panics on failure.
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
